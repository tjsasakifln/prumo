//! PRU-036 to PRU-045: verifications declared in the design basis.
//!
//! Each check names what it verifies, the combination rule it uses and every
//! limit with its reference. Editing validates structure, values and
//! references to the project; the numbers come from `prumo-mechanics` and
//! from the analysis service.
use crate::model::MaterialFamily;
use prumo_mechanics::combinations::CombinationKind;
use prumo_mechanics::concrete::{Bar, ConcreteMaterial, Durability, Forces, SteelMaterial};
use prumo_mechanics::concrete_beam::{Opening, OpeningLimits, ShearModel, Stirrups, TorsionModel};
use prumo_mechanics::concrete_column::{ColumnLimits, CurvatureMethod, EffectiveLength};
use prumo_mechanics::declared::{Coefficient, NormReference, ValueOrigin, text};
use prumo_mechanics::deflection::SpanSupport;
use prumo_mechanics::repeated::{FatigueDetail, Harmonic};
use prumo_mechanics::stability::{Indicator, StructuralMaterial};
use prumo_mechanics::thermal::{Slab, TemperatureTable};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// PRU-053: maior coordenada aceita no plano de uma superfície (m).
const FAR: f64 = 1.0e4;
/// PRU-053: maior número de linhas de barras de um conjunto.
const MAX_LINES: f64 = 20_000.0;

/// Edition that governs the concrete rules of the project. A coefficient of
/// the same standard with another edition is refused.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CodeEdition {
    pub norm: String,
    pub edition: String,
    /// Amendments and errata in force, or the statement that there are none.
    pub amendments: String,
    pub verified_by: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcreteInput {
    pub name: String,
    pub code: CodeEdition,
    pub concrete: ConcreteMaterial,
    pub steel: SteelMaterial,
    pub durability: Durability,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyInput {
    pub name: String,
    /// Nodes of the floor at the top of the storey.
    pub node_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DriftLimit {
    /// Service rule of the drifts.
    pub rule_id: Uuid,
    /// Drift over the height of the storey.
    pub maximum_ratio: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StabilityInput {
    pub rule_id: Uuid,
    pub base_elevation_m: f64,
    /// From the bottom to the top.
    pub storeys: Vec<StoreyInput>,
    pub indicators: Vec<Indicator>,
    /// Actions multiplied by the amplification of the simplified method.
    pub horizontal_action_ids: Vec<Uuid>,
    /// Stiffness reductions used by the model for the physical nonlinearity,
    /// in words: the check does not change the model.
    pub stiffness_hypothesis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torsion_ratio: Option<Coefficient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<DriftLimit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReinforcedSection {
    pub outline_m: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub openings_m: Vec<Vec<[f64; 2]>>,
    pub bars: Vec<Bar>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CrackedModel {
    pub concrete_id: Uuid,
    pub section: ReinforcedSection,
    /// Exponent of (Mr/Ma) in the effective inertia.
    pub inertia_exponent: Coefficient,
    /// Inertia at each section instead of the one of the critical section.
    pub by_section: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceTerm {
    pub action_id: Uuid,
    /// Reduction factor of the service combination, with its reference.
    pub factor: Coefficient,
    /// Sustained: creeps from this step on.
    pub sustained: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceStep {
    pub name: String,
    pub time_days: f64,
    /// Added in this step.
    pub loads: Vec<ServiceTerm>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredModel {
    pub law_id: Uuid,
    /// Age zero of the law on the time axis of the steps (days).
    pub casting_day: f64,
    /// Multiplies the creep coefficient (compression steel and cracking).
    pub creep_factor: Coefficient,
    /// Curvature per unit of shrinkage strain (1/m).
    pub shrinkage_curvature: Coefficient,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeflectionKind {
    /// Everything, without the camber.
    Total,
    /// Total less the camber: appearance only.
    TotalLessCamber,
    /// Instantaneous part of the loads that are not sustained.
    Variable,
    /// What happens after the step named in the limit.
    Incremental,
    /// Difference of displacement between the two ends of the span.
    Differential,
    /// The camber itself.
    Camber,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeflectionLimit {
    /// For example cracks in partitions or appearance.
    pub purpose: String,
    pub kind: DeflectionKind,
    /// Only for `incremental`: name of the step that ends with the partition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_step: Option<String>,
    /// Limit = span/ratio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_ratio: Option<Coefficient>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absolute_m: Option<Coefficient>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeflectionInput {
    /// Members of the span, from the start to the end.
    pub member_ids: Vec<Uuid>,
    pub support: SpanSupport,
    pub combination_kind: CombinationKind,
    /// The first step is the removal of the props.
    pub steps: Vec<ServiceStep>,
    pub end_time_days: f64,
    /// Absent: stiffness of the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cracked: Option<CrackedModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<DeferredModel>,
    #[serde(default)]
    pub camber_m: f64,
    pub limits: Vec<DeflectionLimit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VibrationInput {
    /// Use that produces the action, and its hypotheses.
    pub use_description: String,
    pub excited_node_id: Uuid,
    pub measured_node_id: Uuid,
    pub direction: [f64; 3],
    pub harmonics: Vec<Harmonic>,
    pub frequency_range_hz: [f64; 2],
    pub damping_ratio: Coefficient,
    pub maximum_acceleration_m_per_s2: Coefficient,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_frequency_hz: Option<Coefficient>,
    /// Smallest |fn/f − 1| accepted between a mode and a harmonic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resonance_separation: Option<Coefficient>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadState {
    pub name: String,
    /// Factors of the actions that act together at this moment.
    pub actions: Vec<StateTerm>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StateTerm {
    pub action_id: Uuid,
    pub factor: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FatigueInput {
    pub member_id: Uuid,
    pub position_m: f64,
    /// Point of the section, local axes, from the centroid (m).
    pub point_m: [f64; 2],
    pub detail: FatigueDetail,
    /// States in the order in which they happen; the history repeats.
    pub history: Vec<LoadState>,
    pub repetitions: f64,
    pub history_origin: ValueOrigin,
}

/// What a required time depends on. Never deduced: it is shown with the time.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FireClassification {
    pub occupancy: String,
    pub building_height_m: f64,
    pub floor_area_m2: f64,
    pub origin: ValueOrigin,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionAxis {
    Y,
    Z,
}

/// Interface for the material issues: declared, shown and interpolated, never
/// used as a resistance here.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HotProperty {
    pub material: StructuralMaterial,
    pub name: String,
    /// Retained fraction against temperature (°C).
    pub retained: TemperatureTable,
    pub reference: NormReference,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FireInput {
    pub member_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification: Option<FireClassification>,
    /// Required time (min), read by the user for the classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_time_min: Option<Coefficient>,
    /// Local axis along the depth of `slab`.
    pub axis: SectionAxis,
    pub slab: Slab,
    /// Strain per kelvin of the exposed members.
    pub thermal_expansion_per_k: Coefficient,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hot_properties: Vec<HotProperty>,
    /// Exceptional rule and, for comparison, the normal one.
    pub rule_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_rule_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportLossInput {
    pub rule_id: Uuid,
    pub removed_member_ids: Vec<Uuid>,
    pub removed_support_ids: Vec<Uuid>,
    /// Method that defines the loss.
    pub method: NormReference,
    /// Largest displacement of a node after the loss (m).
    pub maximum_displacement_m: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalForces {
    pub combination: String,
    /// Tension positive, member axes (N, N·m).
    pub forces: Forces,
    pub provenance: ValueOrigin,
}

/// Isolated section, with forces that come from outside the model.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionInput {
    pub concrete_id: Uuid,
    pub section: ReinforcedSection,
    pub stirrup_diameter_m: f64,
    pub demands: Vec<ExternalForces>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BeamStretch {
    pub name: String,
    pub member_id: Uuid,
    pub start_m: f64,
    pub end_m: f64,
    pub bars: Vec<Bar>,
    pub stirrups: Stirrups,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Redistribution {
    /// Support moment multiplied by `factor` at this node.
    pub node_id: Uuid,
    pub factor: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RedistributionLimits {
    /// factor ≥ a + b·(x/d).
    pub ductility: [Coefficient; 2],
    pub minimum_factor: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarChoice {
    pub diameters_m: Vec<f64>,
    pub maximum_count: u32,
    /// Clear distance between bars (m).
    pub clear_spacing_m: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BeamInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    /// Outline of the concrete, member axes; T and L include the flange.
    pub outline_m: Vec<[f64; 2]>,
    pub web_width_m: f64,
    /// Largest flange width that works with the web.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_flange_m: Option<Coefficient>,
    pub stretches: Vec<BeamStretch>,
    /// Tension steel over the gross concrete.
    pub minimum_steel_ratio: Coefficient,
    /// Whole steel over the gross concrete.
    pub maximum_steel_ratio: Coefficient,
    /// Largest x/d at the ultimate state.
    pub maximum_neutral_axis: Coefficient,
    /// Smallest span over depth of the beam model.
    pub minimum_span_depth: Coefficient,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redistribution: Vec<Redistribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redistribution_limits: Option<RedistributionLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<BarChoice>,
    pub shear: ShearModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torsion: Option<TorsionModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub openings: Vec<Opening>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_limits: Option<OpeningLimits>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnStretch {
    /// Up to this fraction of the length.
    pub end_fraction: f64,
    pub section: ReinforcedSection,
}

/// What the local method has to cover. It decides which analysis may feed it,
/// so that the same second order effect is never counted twice.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnRestraint {
    /// Ends held by the structure: the analysis brings the global effect and
    /// the local length is at most the length of the member.
    BetweenNodes,
    /// Isolated cantilever fixed at the start or at the end of the member:
    /// first order forces, and the local method brings the whole effect.
    FixedAtStart,
    FixedAtEnd,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnCreep {
    /// Creep coefficient times the sustained part of the load.
    pub coefficient: Coefficient,
}

/// Difference between the sequence and the structure loaded at once, added to
/// every combination.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedIn {
    pub stage_plan_id: Uuid,
    pub factor: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub member_id: Uuid,
    pub stretches: Vec<ColumnStretch>,
    pub stirrup_diameter_m: f64,
    pub restraint: ColumnRestraint,
    /// Bending about local y and about local z.
    pub length_y: EffectiveLength,
    pub length_z: EffectiveLength,
    pub limits: ColumnLimits,
    /// Absent: only the refined analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curvature_method: Option<CurvatureMethod>,
    /// Refined analysis, also beside the simplified method for comparison.
    pub refined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creep: Option<ColumnCreep>,
    /// Forces of the construction sequence, for columns on transfer beams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_in: Option<LockedIn>,
}

/// Bars of one layer at a constant spacing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarSpacing {
    pub diameter_m: f64,
    pub spacing_m: f64,
}

/// One of the four layers of a slab: effective depth measured from the
/// opposite face, and the bars laid, when they are already chosen.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabLayer {
    pub effective_depth_m: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provided: Option<BarSpacing>,
}

/// The four layers: bars along the reinforcement x and y axes, near the face
/// +z (stretched by positive moments) and near the face −z.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabLayers {
    pub positive_z_x: SlabLayer,
    pub positive_z_y: SlabLayer,
    pub negative_z_x: SlabLayer,
    pub negative_z_y: SlabLayer,
}

/// Cut across which the moments are integrated. It must be perpendicular
/// to one of the reinforcement directions; coordinates in the plane of the
/// surface (m).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabStrip {
    pub name: String,
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    /// Width at each free edge of the cut designed apart from the strip
    /// mean: the twisting moments gather there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_band_m: Option<f64>,
    /// Bars added beside an opening crossed by the cut, to replace the bars
    /// that the opening interrupts (m² on each side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_trimmer_m2: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabInput {
    pub concrete_id: Uuid,
    /// Ultimate rule.
    pub rule_id: Uuid,
    /// Surface of the model, analysed with shells.
    pub surface_id: Uuid,
    /// Angle from the local x of the surface to the reinforcement x (°).
    pub reinforcement_angle_deg: f64,
    pub layers: SlabLayers,
    pub strips: Vec<SlabStrip>,
    /// Steel of each layer over the gross concrete per metre.
    pub minimum_steel_ratio: Coefficient,
    pub maximum_spacing_m: Coefficient,
    /// Largest x/d at the ultimate state.
    pub maximum_neutral_axis: Coefficient,
}

/// End of the column that meets the slab.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberEnd {
    Start,
    End,
}

/// A control perimeter around a rectangle centred on the column: the column
/// itself, or a capital or drop panel, along the local axes of the surface.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingPerimeter {
    pub name: String,
    pub loaded_size_m: [f64; 2],
    pub distance_m: f64,
    pub effective_depth_m: f64,
    /// Flexural steel ratio crossing the perimeter (mean of both directions).
    pub steel_ratio: f64,
    /// The shear reinforcement crosses this perimeter.
    #[serde(default)]
    pub reinforced: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingConcrete {
    pub coefficient: Coefficient,
    pub size_depth_m: Coefficient,
    pub size_maximum: Coefficient,
    pub ratio_maximum: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingReinforcement {
    pub area_per_row_m2: f64,
    pub radial_spacing_m: f64,
    pub angle_deg: f64,
    pub concrete_factor: Coefficient,
    pub steel_factor: Coefficient,
    pub maximum_stress_pa: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub surface_id: Uuid,
    pub member_id: Uuid,
    pub member_end: MemberEnd,
    /// Column section along the local axes of the surface and the effective
    /// depth at its face, for the compression limit.
    pub column_size_m: [f64; 2],
    pub face_effective_depth_m: f64,
    pub perimeters: Vec<PunchingPerimeter>,
    /// Openings closer than this to the column reduce the perimeters.
    pub opening_reach_m: Coefficient,
    /// Share of the transferred moment taken by shear, about x and y.
    pub moment_factor: [Coefficient; 2],
    pub concrete: PunchingConcrete,
    /// Limit at the column face: factor × fcd.
    pub strut_factor: Coefficient,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reinforcement: Option<PunchingReinforcement>,
}

/// Declared crack width model, see `prumo_mechanics::cracking`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CrackWidthModel {
    pub c1: Coefficient,
    pub c2: Coefficient,
    pub c3: Coefficient,
    pub c4: Coefficient,
    pub bond: Coefficient,
    pub region_diameters: Coefficient,
}

/// What is checked in service.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrackingTarget {
    /// Beams, ties and columns: every station of the members, one section.
    Members {
        member_ids: Vec<Uuid>,
        section: ReinforcedSection,
    },
    /// A strip of a solid slab, cut as in the slab check; one bar per
    /// spacing, with the mean Wood–Armer moment of the strip.
    SlabStrip {
        surface_id: Uuid,
        reinforcement_angle_deg: f64,
        strip: SlabStrip,
        positive_z: SlabLayer,
        negative_z: SlabLayer,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CrackingInput {
    pub concrete_id: Uuid,
    /// Service rule of the crack width and of the short-term stresses.
    pub rule_id: Uuid,
    /// Quasi-permanent rule of the long term.
    pub sustained_rule_id: Uuid,
    pub target: CrackingTarget,
    pub creep_coefficient: Coefficient,
    /// Free shrinkage strain of the concrete, shortening positive.
    pub shrinkage_strain: Coefficient,
    pub width: CrackWidthModel,
    pub width_limit_m: Coefficient,
    /// Limits: factor × fck and factor × fyk.
    pub concrete_stress_factor: Coefficient,
    pub steel_stress_factor: Coefficient,
}

/// Vertical bar of a wall cut: position along the cut from its start and
/// offset from the middle plane towards +z.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallBar {
    pub position_m: f64,
    pub offset_m: f64,
    pub diameter_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallCutInput {
    pub name: String,
    /// Cut in the surface frame; the forces across it are checked.
    pub start_m: [f64; 2],
    pub end_m: [f64; 2],
    pub bars: Vec<WallBar>,
    /// Horizontal steel over the gross concrete of the wall.
    pub horizontal_steel_ratio: f64,
    /// Horizontal bars, outside the vertical ones (m).
    pub horizontal_diameter_m: f64,
    /// Effective height of the wall at this cut, with its reference.
    pub effective_height_m: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub surface_id: Uuid,
    pub cuts: Vec<WallCutInput>,
    /// The wall belongs to a cast-in-place wall system, whose own check is
    /// not implemented and is not replaced by this one. Always declared.
    pub cast_in_place_system: bool,
    /// Largest slenderness le·√12/t.
    pub slenderness_limit: Coefficient,
    /// Slenderness up to which local second-order effects may be ignored.
    pub local_second_order_limit: Coefficient,
    /// Shear: (τc + ρh·fyd)·t·k·L and strut factor·fcd·t·k·L.
    pub shear_concrete_pa: Coefficient,
    pub shear_length_factor: Coefficient,
    pub strut_factor: Coefficient,
    /// Elastic edge stress above factor·fcd asks for a boundary element.
    pub edge_stress_factor: Coefficient,
    /// Smallest out-of-plane eccentricity of the compression (m).
    pub minimum_eccentricity_m: Coefficient,
    /// Largest spacing of the vertical bars along the cut, per face (m).
    pub maximum_bar_spacing_m: Coefficient,
}

/// PRU-051: one analytical member of the beam line, with its own section.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetailSpan {
    pub member_id: Uuid,
    /// Concrete outline in the detail frame (y, z), shared by all spans.
    pub outline_m: Vec<[f64; 2]>,
    pub web_width_m: f64,
}

/// Longitudinal position of bars in the section, in the detail frame.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarLine {
    pub name: String,
    pub position_m: [f64; 2],
}

/// Straight bar along the beam line, measured from the start of the first
/// span. Bars of the same line that overlap are lapped.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetailBar {
    pub line: String,
    pub diameter_m: f64,
    pub start_m: f64,
    pub end_m: f64,
    /// Hook extension at each end (0 without hook).
    #[serde(default)]
    pub hooks_m: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StirrupZone {
    pub start_m: f64,
    pub end_m: f64,
    pub stirrups: Stirrups,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportWidth {
    pub node_id: Uuid,
    pub width_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BeamDetailingInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub spans: Vec<DetailSpan>,
    pub lines: Vec<BarLine>,
    pub bars: Vec<DetailBar>,
    pub stirrups: Vec<StirrupZone>,
    pub supports: Vec<SupportWidth>,
    pub shear: ShearModel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torsion: Option<TorsionModel>,
    /// Design bond stress of the ribbed bars.
    pub bond_strength_pa: Coefficient,
    /// Anchorage length with a hook over the straight one.
    pub hook_factor: Coefficient,
    /// Smallest hook extension, in bar diameters, for the hook factor.
    pub minimum_hook_diameters: Coefficient,
    /// Lap length over the anchorage length.
    pub lap_factor: Coefficient,
    /// Laps whose centres are closer than this factor times the lap length
    /// are in the same region.
    pub lap_region_factor: Coefficient,
    /// Largest share of the bars of a face lapped in the same region.
    pub maximum_lapped_fraction: Coefficient,
    /// Clear distance between bars of different lines.
    pub clear_spacing_m: Coefficient,
    pub maximum_stirrup_spacing_m: Coefficient,
    /// Smallest straight length past the inner face of an end support.
    pub minimum_support_anchorage_m: Coefficient,
    pub steel_density_kg_m3: Coefficient,
}

/// PRU-052: one analytical member of a column line, with its own section.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnSegment {
    pub member_id: Uuid,
    /// Convex concrete outline in the section frame (y, z), shared by all
    /// segments.
    pub outline_m: Vec<[f64; 2]>,
    /// Effective length for the local slenderness of the segment.
    pub effective_length_m: f64,
}

/// Ties along the column line: a closed path through the tie centreline.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TieZone {
    pub start_m: f64,
    pub end_m: f64,
    pub diameter_m: f64,
    pub spacing_m: f64,
    /// Convex path through the tie centreline.
    pub path_m: Vec<[f64; 2]>,
    /// Cross-ties at each tie level, from end to end.
    #[serde(default)]
    pub cross_ties_m: Vec<[[f64; 2]; 2]>,
    /// Hook extensions added to each tie and cross-tie for the cut length.
    #[serde(default)]
    pub hooks_m: f64,
}

/// Beam bar crossing or ending in a column joint.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JointBar {
    pub name: String,
    /// Direction of the bar: along y (lateral coordinate z) or along z.
    pub axis: SectionAxis,
    /// Coordinate across the bar in the section frame.
    pub lateral_m: f64,
    /// Height of the bar axis above the joint node.
    pub elevation_m: f64,
    pub diameter_m: f64,
    /// The bar ends in the joint (entering from one face) instead of
    /// crossing it.
    #[serde(default)]
    pub ends_in_joint: bool,
    #[serde(default)]
    pub hook_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnJoint {
    pub node_id: Uuid,
    /// Joint height below and above the node (beam soffit and top).
    pub below_m: f64,
    pub above_m: f64,
    pub bars: Vec<JointBar>,
}

/// PRU-052: reinforcement of a column line through its joints. Bars are
/// measured from the base of the first segment and may start below it
/// (starter bars in the foundation).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnDetailingInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub segments: Vec<ColumnSegment>,
    pub lines: Vec<BarLine>,
    pub bars: Vec<DetailBar>,
    pub ties: Vec<TieZone>,
    pub joints: Vec<ColumnJoint>,
    pub bond_strength_pa: Coefficient,
    pub hook_factor: Coefficient,
    pub minimum_hook_diameters: Coefficient,
    pub lap_factor: Coefficient,
    /// Clear distance between bars, column and beam bars alike.
    pub clear_spacing_m: Coefficient,
    /// Tie spacing: the least of the absolute value, the factor times the
    /// least side and the factor times the least longitudinal diameter.
    pub maximum_tie_spacing_m: Coefficient,
    pub tie_spacing_side_factor: Coefficient,
    pub tie_spacing_bar_factor: Coefficient,
    /// Least tie diameter over the largest longitudinal diameter.
    pub minimum_tie_ratio: Coefficient,
    /// Largest distance from a bar to the nearest tie corner.
    pub restrained_distance_m: Coefficient,
    pub minimum_steel_ratio: Coefficient,
    pub maximum_steel_ratio: Coefficient,
    /// Local slenderness up to which the local second-order effects may be
    /// ignored; above it this check does not conclude.
    pub neglect_slenderness: Coefficient,
    /// Least first-order eccentricity a + b·h, in each direction.
    pub minimum_eccentricity_m: Coefficient,
    pub minimum_eccentricity_factor: Coefficient,
    pub steel_density_kg_m3: Coefficient,
}

/// PRU-053: face of a surface where a bar set lies.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum SurfaceFace {
    #[serde(rename = "+z")]
    Positive,
    #[serde(rename = "-z")]
    Negative,
}

/// Direction of the bars: along the reinforcement x or y axis.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BarDirection {
    X,
    Y,
}

/// A surface analysed with shells whose bars are detailed.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DetailSurface {
    pub surface_id: Uuid,
    /// Angle from the local x of the surface to the reinforcement x (°).
    pub reinforcement_angle_deg: f64,
    /// Direction laid nearest to both faces (outer layer).
    pub outer_direction: BarDirection,
    /// Cuts where the moments are compared with the bars that cross them.
    #[serde(default)]
    pub strips: Vec<SlabStrip>,
}

/// What a bar set is for.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BarSetRole {
    Main {},
    /// Bars beside an opening of the surface (index in its openings) that
    /// replace the bars it interrupts.
    Opening {
        opening: usize,
    },
}

/// Straight bars at a constant spacing over a convex region of the plane of
/// the surface.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarSet {
    pub name: String,
    /// Index in `surfaces`.
    pub surface: usize,
    pub face: SurfaceFace,
    pub direction: BarDirection,
    pub diameter_m: f64,
    pub spacing_m: f64,
    /// Convex region in the plane of the surface (m).
    pub region_m: Vec<[f64; 2]>,
    pub role: BarSetRole,
    /// Set of a neighbouring surface that carries these bars on across the
    /// common edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<String>,
}

/// Shear studs or links of a punching check, in rows around the column.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingSet {
    pub name: String,
    pub surface: usize,
    /// Punching check that asks for this reinforcement.
    pub check_id: Uuid,
    pub diameter_m: f64,
    pub per_row: usize,
    pub rows: usize,
    /// From the column face to the first row, and between rows (m).
    pub first_row_m: f64,
    pub radial_spacing_m: f64,
    /// Length of each stud or link (cut length, m).
    pub height_m: f64,
    /// Angle between the studs and the plane of the slab (°); must be the
    /// one of the punching check.
    pub angle_deg: f64,
}

/// PRU-053: bars of solid slabs, walls and stair flights analysed with
/// shells.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceDetailingInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub surfaces: Vec<DetailSurface>,
    pub bar_sets: Vec<BarSet>,
    #[serde(default)]
    pub punching_sets: Vec<PunchingSet>,
    pub bond_strength_pa: Coefficient,
    pub maximum_spacing_m: Coefficient,
    /// Steel of each main set over the gross concrete per metre.
    pub minimum_steel_ratio: Coefficient,
    /// Band beside an opening where its reinforcement counts.
    pub opening_reach_m: Coefficient,
    pub steel_density_kg_m3: Coefficient,
    /// Height of the set labels in the drawings (m of the model).
    pub label_height_m: Coefficient,
    /// Largest x/d at the ultimate limit state with the detailed bars.
    pub maximum_neutral_axis: Coefficient,
    /// Largest distance from the column face to the first row of studs.
    pub punching_first_row_m: Coefficient,
}

/// Plane of a strut-and-tie region in global coordinates.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaneFrame {
    pub origin_m: [f64; 3],
    pub u: [f64; 3],
    pub v: [f64; 3],
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StmSupport {
    Pin {},
    Roller { direction: [f64; 2] },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StmNode {
    pub name: String,
    pub position_m: [f64; 2],
    /// Width of the bearing plate or loaded face, for loads and supports.
    #[serde(default)]
    pub bearing_width_m: Option<f64>,
    #[serde(default)]
    pub support: Option<StmSupport>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StmRole {
    Strut,
    Tie,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrutShape {
    Prismatic,
    Bottle,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StmMember {
    pub name: String,
    pub nodes: [String; 2],
    pub role: StmRole,
    /// Strut width at its nodes (m).
    #[serde(default)]
    pub width_m: Option<f64>,
    #[serde(default)]
    pub shape: Option<StrutShape>,
    /// Tie steel (m²) and bar diameter (m).
    #[serde(default)]
    pub steel_area_m2: Option<f64>,
    #[serde(default)]
    pub bar_diameter_m: Option<f64>,
    /// Straight anchorage available beyond each node; absent where the tie
    /// goes on as another tie in line.
    #[serde(default)]
    pub anchorage_m: [Option<f64>; 2],
}

/// What acts on the region at a node: the end of an analytical member
/// outside the region, or the reaction of an analytical support inside it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StmSource {
    MemberEnd {
        member_id: Uuid,
        member_end: MemberEnd,
    },
    Support {
        node_id: Uuid,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StmLoad {
    pub node: String,
    pub source: StmSource,
    /// Second node: the force and the in-plane moment of the member end
    /// are split into two forces at `node` and here (chords of a section).
    #[serde(default)]
    pub couple_node: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrutTieInput {
    pub concrete_id: Uuid,
    pub rule_id: Uuid,
    pub frame: PlaneFrame,
    pub thickness_m: f64,
    pub outline: Vec<[f64; 2]>,
    #[serde(default)]
    pub openings: Vec<Vec<[f64; 2]>>,
    pub nodes: Vec<StmNode>,
    pub members: Vec<StmMember>,
    pub loads: Vec<StmLoad>,
    /// Analytical members that model the region itself: their ends inside
    /// it are internal and their forces are not loads.
    #[serde(default)]
    pub region_members: Vec<Uuid>,
    /// Largest reaction of the model supports over the largest load: the
    /// loads that enter the region have to balance, and the supports only
    /// hold the model in place.
    pub balance_tolerance: Coefficient,
    /// Smallest anchorage: fraction of the length at fyd, multiple of the
    /// bar diameter and absolute length (m).
    pub minimum_anchorage: [Coefficient; 3],
    pub strut_factor_prismatic: Coefficient,
    pub strut_factor_bottle: Coefficient,
    pub node_factor_ccc: Coefficient,
    pub node_factor_cct: Coefficient,
    pub node_factor_ctt: Coefficient,
    pub bond_strength_pa: Coefficient,
    pub minimum_angle_deg: Coefficient,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CheckKind {
    Stability(Box<StabilityInput>),
    Deflection(Box<DeflectionInput>),
    Vibration(Box<VibrationInput>),
    Fatigue(Box<FatigueInput>),
    Fire(Box<FireInput>),
    SupportLoss(Box<SupportLossInput>),
    ConcreteSection(Box<SectionInput>),
    ConcreteBeam(Box<BeamInput>),
    ConcreteColumn(Box<ColumnInput>),
    ConcreteSlab(Box<SlabInput>),
    Punching(Box<PunchingInput>),
    Cracking(Box<CrackingInput>),
    Wall(Box<WallInput>),
    StrutTie(Box<StrutTieInput>),
    BeamDetailing(Box<BeamDetailingInput>),
    ColumnDetailing(Box<ColumnDetailingInput>),
    SurfaceDetailing(Box<SurfaceDetailingInput>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CheckInput {
    pub name: String,
    pub kind: CheckKind,
}

/// Every coefficient inside a record, found in its JSON form.
pub fn coefficients(value: &Value) -> Vec<Coefficient> {
    let mut out = Vec::new();
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(o) => {
                if o.len() == 2
                    && o.contains_key("reference")
                    && let Ok(c) = serde_json::from_value(v.clone())
                {
                    out.push(c);
                } else {
                    stack.extend(o.values().rev());
                }
            }
            Value::Array(a) => stack.extend(a.iter().rev()),
            _ => {}
        }
    }
    out
}

fn same_norm(a: &str, b: &str) -> bool {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    };
    clean(a) == clean(b)
}

impl CodeEdition {
    /// The rules executed must come from the edition linked to the project.
    pub fn conflicts(&self, value: &Value) -> Option<String> {
        coefficients(value)
            .into_iter()
            .find(|c| {
                same_norm(&c.reference.norm, &self.norm)
                    && c.reference.edition.trim() != self.edition.trim()
            })
            .map(|c| {
                format!(
                    "o coeficiente de {} usa a edição {} e o projeto está vinculado à edição {}",
                    c.reference.item, c.reference.edition, self.edition
                )
            })
    }
}

impl ConcreteInput {
    pub fn error(&self) -> Option<String> {
        let c = &self.code;
        if ![
            &self.name,
            &c.norm,
            &c.edition,
            &c.amendments,
            &c.verified_by,
        ]
        .iter()
        .all(|t| text(t, 2_000))
        {
            return Some("informe nome, norma, edição, emendas e quem conferiu".into());
        }
        self.concrete
            .error()
            .or_else(|| self.steel.error())
            .or_else(|| self.durability.error(&self.concrete))
            .map(|e| format!("{}: {}", e.code, e.message.trim_end_matches('.')))
            .or_else(|| {
                serde_json::to_value(self)
                    .ok()
                    .and_then(|v| c.conflicts(&v))
            })
    }
}

/// What a check may point to.
pub struct Scope<'a> {
    pub members: &'a BTreeSet<Uuid>,
    pub nodes: &'a BTreeSet<Uuid>,
    pub supports: &'a BTreeSet<Uuid>,
    pub actions: BTreeSet<Uuid>,
    pub rules: BTreeSet<Uuid>,
    pub laws: BTreeSet<Uuid>,
    pub plans: BTreeSet<Uuid>,
    pub concretes: BTreeSet<Uuid>,
    pub surfaces: BTreeSet<Uuid>,
}

fn all<'a>(
    ids: impl IntoIterator<Item = &'a Uuid>,
    set: &BTreeSet<Uuid>,
    what: &str,
) -> Result<(), String> {
    ids.into_iter()
        .find(|id| !set.contains(id))
        .map_or(Ok(()), |id| Err(format!("{what} {id} inexistente")))
}
/// Simple outline and openings strictly inside it, without crossings.
fn polygon_error(outline: &[[f64; 2]], openings: &[Vec<[f64; 2]>]) -> Result<(), String> {
    let side = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]| {
        side(c, d, a) * side(c, d, b) < 0.0 && side(a, b, c) * side(a, b, d) < 0.0
    };
    let edges = |r: &[[f64; 2]]| -> Vec<[[f64; 2]; 2]> {
        (0..r.len()).map(|i| [r[i], r[(i + 1) % r.len()]]).collect()
    };
    let rings: Vec<&[[f64; 2]]> = std::iter::once(outline)
        .chain(openings.iter().map(Vec::as_slice))
        .collect();
    let all: Vec<[[f64; 2]; 2]> = rings.iter().flat_map(|r| edges(r)).collect();
    for (i, e) in all.iter().enumerate() {
        if all[i + 1..].iter().any(|f| cross(e[0], e[1], f[0], f[1])) {
            return Err("contorno ou abertura com arestas que se cruzam".into());
        }
    }
    let inside = |ring: &[[f64; 2]], p: [f64; 2]| {
        let mut c = false;
        for [a, b] in edges(ring) {
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                c = !c;
            }
        }
        c
    };
    if openings.iter().flatten().any(|p| !inside(outline, *p)) {
        return Err("abertura fora do contorno".into());
    }
    Ok(())
}

fn finite(v: &[f64], what: &str) -> Result<(), String> {
    if v.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(format!("{what}: valor não finito"))
    }
}
fn positive(v: f64, what: &str) -> Result<(), String> {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(format!("{what}: valor positivo"))
    }
}
/// Bar lines and straight bars of a detail (PRU-051 and PRU-052). Along a
/// line each bar overlaps at most the one before and the one after, and none
/// lies inside another.
fn detail_bars(lines: &[BarLine], bars: &[DetailBar], lowest: f64) -> Result<(), String> {
    count(lines.len(), 1, 100, "posições de barras")?;
    unique(lines.iter().map(|x| x.name.as_str()), "posição")?;
    for x in lines {
        if !text(&x.name, 200) {
            return Err("posição sem nome".into());
        }
        finite(&x.position_m, "posição")?;
    }
    count(bars.len(), 1, 1000, "barras")?;
    for b in bars {
        if !lines.iter().any(|l| l.name == b.line) {
            return Err(format!("barra em posição inexistente '{}'", b.line));
        }
        if !(0.005..=0.05).contains(&b.diameter_m) {
            return Err("bitola de 5 a 50 mm".into());
        }
        if !(b.start_m >= lowest && b.end_m > b.start_m && b.end_m.is_finite()) {
            return Err("barra com início e fim crescentes".into());
        }
        if b.hooks_m
            .iter()
            .any(|h| !(h.is_finite() && (0.0..=2.0).contains(h)))
        {
            return Err("gancho com extensão de 0 a 2 m".into());
        }
    }
    // Na mesma posição, cada barra se sobrepõe no máximo à
    // anterior e à seguinte, sem ficar contida em outra.
    for l in lines {
        let mut own: Vec<&DetailBar> = bars.iter().filter(|b| b.line == l.name).collect();
        own.sort_by(|a, b| a.start_m.total_cmp(&b.start_m));
        for (i, b) in own.iter().enumerate().skip(1) {
            let before = own[i - 1];
            if b.end_m <= before.end_m || b.start_m == before.start_m {
                return Err(format!("barra contida em outra na posição '{}'", l.name));
            }
            if i > 1 && b.start_m < own[i - 2].end_m {
                return Err(format!("três barras sobrepostas na posição '{}'", l.name));
            }
        }
    }
    Ok(())
}
/// Convex polygon in either orientation, without repeated vertices.
fn convex(ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    let mut sign = 0.0_f64;
    for i in 0..n {
        let (a, b, c) = (ring[i], ring[(i + 1) % n], ring[(i + 2) % n]);
        if (b[0] - a[0]).hypot(b[1] - a[1]) < 1.0e-9 {
            return false;
        }
        let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
        if cross.abs() < 1.0e-12 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}
fn none(e: Option<String>) -> Result<(), String> {
    e.map_or(Ok(()), Err)
}
fn count(n: usize, min: usize, max: usize, what: &str) -> Result<(), String> {
    if (min..=max).contains(&n) {
        Ok(())
    } else {
        Err(format!("{what}: de {min} a {max}"))
    }
}
fn unique<T: Ord>(v: impl IntoIterator<Item = T>, what: &str) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    if v.into_iter().all(|x| seen.insert(x)) {
        Ok(())
    } else {
        Err(format!("{what} repetido"))
    }
}

pub fn structural(family: MaterialFamily) -> StructuralMaterial {
    match family {
        MaterialFamily::Concrete => StructuralMaterial::Concrete,
        MaterialFamily::Steel => StructuralMaterial::Steel,
        MaterialFamily::Timber => StructuralMaterial::Timber,
        MaterialFamily::Generic => StructuralMaterial::Generic,
    }
}

impl CheckInput {
    #[allow(clippy::too_many_lines)]
    pub fn error(&self, s: &Scope<'_>) -> Result<(), String> {
        match &self.kind {
            CheckKind::Stability(c) => {
                all([&c.rule_id], &s.rules, "regra")?;
                count(c.storeys.len(), 1, 300, "pavimentos")?;
                count(c.indicators.len(), 1, 10, "indicadores")?;
                unique(c.storeys.iter().map(|x| x.name.as_str()), "pavimento")?;
                for x in &c.storeys {
                    count(x.node_ids.len(), 1, 10_000, "nós do pavimento")?;
                    all(&x.node_ids, s.nodes, "nó")?;
                }
                all(&c.horizontal_action_ids, &s.actions, "ação")?;
                finite(&[c.base_elevation_m], "cota da base")?;
                if !text(&c.stiffness_hypothesis, 2_000) {
                    return Err("declare a hipótese de rigidez usada no modelo".into());
                }
                c.indicators.iter().try_for_each(|i| none(i.error()))?;
                none(
                    c.torsion_ratio
                        .as_ref()
                        .and_then(|t| t.error("limite de torção", 1.0, 10.0)),
                )?;
                if let Some(d) = &c.drift {
                    all([&d.rule_id], &s.rules, "regra")?;
                    none(
                        d.maximum_ratio
                            .error("deslocamento relativo máximo", 1.0e-6, 0.2),
                    )?;
                }
            }
            CheckKind::Deflection(c) => {
                count(c.member_ids.len(), 1, 100, "barras do vão")?;
                all(&c.member_ids, s.members, "barra")?;
                if !matches!(
                    c.combination_kind,
                    CombinationKind::ServiceQuasiPermanent
                        | CombinationKind::ServiceFrequent
                        | CombinationKind::ServiceRare
                ) {
                    return Err("deslocamentos usam combinação de serviço".into());
                }
                count(c.steps.len(), 1, 50, "etapas")?;
                unique(c.steps.iter().map(|x| x.name.as_str()), "etapa")?;
                for x in &c.steps {
                    finite(&[x.time_days], "tempo")?;
                    for l in &x.loads {
                        all([&l.action_id], &s.actions, "ação")?;
                        none(l.factor.error("fator de serviço", -10.0, 10.0))?;
                    }
                }
                if c.steps.windows(2).any(|w| w[1].time_days < w[0].time_days)
                    || !c.end_time_days.is_finite()
                    || c.steps
                        .last()
                        .is_some_and(|x| c.end_time_days < x.time_days)
                {
                    return Err("tempos crescentes, com o fim depois da última etapa".into());
                }
                if let Some(m) = &c.cracked {
                    all([&m.concrete_id], &s.concretes, "concreto")?;
                    none(
                        m.inertia_exponent
                            .error("expoente da inércia efetiva", 1.0, 6.0),
                    )?;
                }
                if let Some(d) = &c.deferred {
                    all([&d.law_id], &s.laws, "lei no tempo")?;
                    finite(&[d.casting_day], "dia da concretagem")?;
                    none(d.creep_factor.error("fator da fluência", 0.0, 5.0))?;
                    none(
                        d.shrinkage_curvature
                            .error("curvatura de retração", 0.0, 1000.0),
                    )?;
                    if c.steps.first().is_some_and(|x| x.time_days < d.casting_day) {
                        return Err("a primeira etapa vem antes da concretagem".into());
                    }
                }
                if !c.camber_m.is_finite() || c.camber_m < 0.0 {
                    return Err("contraflecha nula ou positiva".into());
                }
                count(c.limits.len(), 1, 20, "limites")?;
                for l in &c.limits {
                    if !text(&l.purpose, 2_000)
                        || (l.span_ratio.is_none() && l.absolute_m.is_none())
                    {
                        return Err(
                            "cada limite tem finalidade e valor relativo ao vão ou absoluto".into(),
                        );
                    }
                    none(
                        l.span_ratio
                            .as_ref()
                            .and_then(|v| v.error("razão do vão", 1.0, 10_000.0)),
                    )?;
                    none(
                        l.absolute_m
                            .as_ref()
                            .and_then(|v| v.error("limite absoluto (m)", 0.0, 1.0)),
                    )?;
                    let known = l
                        .after_step
                        .as_ref()
                        .is_some_and(|n| c.steps.iter().any(|x| x.name == *n));
                    if (l.kind == DeflectionKind::Incremental) != l.after_step.is_some()
                        || (l.after_step.is_some() && !known)
                    {
                        return Err("o deslocamento incremental, e só ele, nomeia a etapa em que a vedação fica pronta".into());
                    }
                }
            }
            CheckKind::Vibration(c) => {
                all([&c.excited_node_id, &c.measured_node_id], s.nodes, "nó")?;
                if !text(&c.use_description, 2_000) {
                    return Err("descreva o uso que produz a ação".into());
                }
                count(c.harmonics.len(), 1, 20, "harmônicos")?;
                unique(c.harmonics.iter().map(|h| h.order), "harmônico")?;
                for h in &c.harmonics {
                    positive(h.amplitude_n, "amplitude")?;
                    if h.order == 0 || !h.origin.stated() {
                        return Err("harmônico com ordem, fonte e justificativa".into());
                    }
                }
                let n = c.direction.iter().map(|v| v * v).sum::<f64>().sqrt();
                if !n.is_finite() || (n - 1.0).abs() > 1.0e-6 {
                    return Err("direção unitária".into());
                }
                let [a, b] = c.frequency_range_hz;
                if !a.is_finite() || !b.is_finite() || a <= 0.0 || b < a || b > 1000.0 {
                    return Err("faixa de frequência crescente, até 1000 Hz".into());
                }
                none(c.damping_ratio.error("amortecimento", 1.0e-5, 0.5))?;
                none(
                    c.maximum_acceleration_m_per_s2
                        .error("aceleração máxima", 1.0e-6, 100.0),
                )?;
                none(
                    c.minimum_frequency_hz
                        .as_ref()
                        .and_then(|v| v.error("frequência mínima", 1.0e-3, 1000.0)),
                )?;
                none(
                    c.resonance_separation
                        .as_ref()
                        .and_then(|v| v.error("afastamento da ressonância", 0.0, 10.0)),
                )?;
            }
            CheckKind::Fatigue(c) => {
                all([&c.member_id], s.members, "barra")?;
                finite(&c.point_m, "ponto da seção")?;
                if !c.position_m.is_finite() || c.position_m < 0.0 {
                    return Err("posição na barra nula ou positiva".into());
                }
                none(c.detail.error())?;
                count(c.history.len(), 2, 2_000, "estados da história")?;
                for h in &c.history {
                    all(h.actions.iter().map(|a| &a.action_id), &s.actions, "ação")?;
                    finite(
                        &h.actions.iter().map(|a| a.factor).collect::<Vec<_>>(),
                        "fator",
                    )?;
                }
                positive(c.repetitions, "repetições da história")?;
                if !c.history_origin.stated() {
                    return Err("origem da história de ações".into());
                }
            }
            CheckKind::Fire(c) => {
                count(c.member_ids.len(), 1, 10_000, "barras expostas")?;
                all(&c.member_ids, s.members, "barra")?;
                unique(&c.member_ids, "barra exposta")?;
                all(
                    std::iter::once(&c.rule_id).chain(&c.normal_rule_id),
                    &s.rules,
                    "regra",
                )?;
                none(c.slab.error().map(|e| e.message))?;
                none(
                    c.thermal_expansion_per_k
                        .error("dilatação térmica", 0.0, 1.0e-3),
                )?;
                none(
                    c.required_time_min
                        .as_ref()
                        .and_then(|v| v.error("tempo requerido (min)", 1.0, 1440.0)),
                )?;
                if let Some(f) = &c.classification
                    && (!text(&f.occupancy, 2_000)
                        || !f.origin.stated()
                        || !(f.building_height_m >= 0.0 && f.floor_area_m2 > 0.0))
                {
                    return Err("enquadramento com ocupação, altura, área e origem".into());
                }
                for h in &c.hot_properties {
                    if !text(&h.name, 200) || !h.reference.stated() {
                        return Err("propriedade a quente com nome e referência".into());
                    }
                    none(h.retained.error(&h.name))?;
                }
            }
            CheckKind::SupportLoss(c) => {
                all([&c.rule_id], &s.rules, "regra")?;
                all(&c.removed_member_ids, s.members, "barra")?;
                all(&c.removed_support_ids, s.supports, "apoio")?;
                if c.removed_member_ids.is_empty() && c.removed_support_ids.is_empty() {
                    return Err("diga qual barra ou apoio é perdido".into());
                }
                if !c.method.stated() {
                    return Err("a perda de suporte só vale num método definido: informe norma, edição, item e condição".into());
                }
                none(
                    c.maximum_displacement_m
                        .error("deslocamento máximo", 1.0e-6, 10.0),
                )?;
            }
            CheckKind::ConcreteSection(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                count(c.demands.len(), 1, 1_000, "solicitações")?;
                for d in &c.demands {
                    if !text(&d.combination, 200) || !d.provenance.stated() {
                        return Err("cada solicitação externa tem combinação e procedência".into());
                    }
                    finite(&[d.forces.n, d.forces.my, d.forces.mz], "esforços")?;
                }
                if !(0.0..=0.05).contains(&c.stirrup_diameter_m) {
                    return Err("diâmetro do estribo de 0 a 50 mm".into());
                }
            }
            CheckKind::ConcreteBeam(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                positive(c.web_width_m, "largura da alma")?;
                count(c.stretches.len(), 1, 200, "trechos")?;
                unique(c.stretches.iter().map(|x| x.name.as_str()), "trecho")?;
                for x in &c.stretches {
                    all([&x.member_id], s.members, "barra")?;
                    if !(x.start_m >= 0.0 && x.end_m > x.start_m && x.end_m.is_finite()) {
                        return Err(format!("trecho '{}' com início e fim crescentes", x.name));
                    }
                    none(x.stirrups.error())?;
                }
                none(c.minimum_steel_ratio.error("taxa mínima", 0.0, 0.05))?;
                none(c.maximum_steel_ratio.error("taxa máxima", 0.0, 0.2))?;
                none(c.maximum_neutral_axis.error("x/d máximo", 0.05, 1.0))?;
                none(
                    c.minimum_span_depth
                        .error("vão sobre altura mínimo", 0.0, 50.0),
                )?;
                none(
                    c.effective_flange_m
                        .as_ref()
                        .and_then(|v| v.error("largura colaborante", 0.01, 50.0)),
                )?;
                all(c.redistribution.iter().map(|r| &r.node_id), s.nodes, "nó")?;
                unique(
                    c.redistribution.iter().map(|r| r.node_id),
                    "nó da redistribuição",
                )?;
                if c.redistribution
                    .iter()
                    .any(|r| !(0.1..=1.0).contains(&r.factor))
                {
                    return Err(
                        "a redistribuição reduz o momento do apoio, com fator de 0,1 a 1".into(),
                    );
                }
                match &c.redistribution_limits {
                    None if !c.redistribution.is_empty() => {
                        return Err(
                            "redistribuição sem os limites de ductilidade que a autorizam".into(),
                        );
                    }
                    Some(l) => {
                        none(l.ductility[0].error("ductilidade, termo constante", 0.0, 1.0))?;
                        none(l.ductility[1].error("ductilidade, termo de x/d", 0.0, 5.0))?;
                        none(l.minimum_factor.error("redistribuição mínima", 0.1, 1.0))?;
                    }
                    None => {}
                }
                if let Some(b) = &c.choice {
                    count(b.diameters_m.len(), 1, 20, "diâmetros")?;
                    if b.diameters_m.iter().any(|d| !(0.003..=0.06).contains(d))
                        || !(2..=40).contains(&b.maximum_count)
                    {
                        return Err("bitolas de 3 a 60 mm e de 2 a 40 barras".into());
                    }
                    none(b.clear_spacing_m.error("espaçamento livre", 0.001, 0.5))?;
                }
                none(c.shear.error())?;
                none(c.torsion.as_ref().and_then(TorsionModel::error))?;
                for o in &c.openings {
                    let id = Uuid::parse_str(&o.member_id).map_err(|_| "abertura sem barra")?;
                    all([&id], s.members, "barra")?;
                    positive(o.width_m, "abertura")?;
                    positive(o.height_m, "abertura")?;
                    positive(o.centre_m, "abertura")?;
                }
                if let Some(l) = &c.opening_limits {
                    none(l.height_ratio.error("altura da abertura", 0.0, 1.0))?;
                    none(l.width_ratio.error("largura da abertura", 0.0, 5.0))?;
                    none(
                        l.support_distance_ratio
                            .error("distância ao apoio", 0.0, 20.0),
                    )?;
                }
            }
            CheckKind::ConcreteColumn(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                all([&c.member_id], s.members, "barra")?;
                if let Some(l) = &c.locked_in {
                    all([&l.stage_plan_id], &s.plans, "sequência")?;
                    none(l.factor.error("fator dos esforços de montagem", 0.0, 5.0))?;
                }
                count(c.stretches.len(), 1, 20, "trechos")?;
                let ends: Vec<f64> = c.stretches.iter().map(|x| x.end_fraction).collect();
                if ends.windows(2).any(|w| w[1] <= w[0])
                    || ends[0] <= 0.0
                    || ends.last() != Some(&1.0)
                {
                    return Err("trechos com frações crescentes até 1".into());
                }
                none(c.length_y.error())?;
                none(c.length_z.error())?;
                none(c.limits.error())?;
                none(c.curvature_method.as_ref().and_then(CurvatureMethod::error))?;
                if c.curvature_method.is_none() && !c.refined {
                    return Err("escolha ao menos um método local".into());
                }
                none(
                    c.creep
                        .as_ref()
                        .and_then(|k| k.coefficient.error("coeficiente de fluência", 0.0, 10.0)),
                )?;
                if !(0.0..=0.05).contains(&c.stirrup_diameter_m) {
                    return Err("diâmetro do estribo de 0 a 50 mm".into());
                }
            }
            CheckKind::ConcreteSlab(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                all([&c.surface_id], &s.surfaces, "superfície")?;
                finite(&[c.reinforcement_angle_deg], "ângulo da armadura")?;
                if c.reinforcement_angle_deg.abs() > 90.0 {
                    return Err("ângulo da armadura de −90° a 90°".into());
                }
                let l = &c.layers;
                for layer in [
                    l.positive_z_x,
                    l.positive_z_y,
                    l.negative_z_x,
                    l.negative_z_y,
                ] {
                    positive(layer.effective_depth_m, "altura útil")?;
                    if let Some(b) = layer.provided
                        && !((0.003..=0.05).contains(&b.diameter_m)
                            && b.spacing_m.is_finite()
                            && b.spacing_m >= b.diameter_m
                            && b.spacing_m <= 1.0)
                    {
                        return Err("barras de 3 a 50 mm, espaçamento do diâmetro a 1 m".into());
                    }
                }
                count(c.strips.len(), 1, 200, "faixas")?;
                unique(c.strips.iter().map(|x| x.name.as_str()), "faixa")?;
                for x in &c.strips {
                    if !text(&x.name, 200) {
                        return Err("faixa sem nome".into());
                    }
                    finite(
                        &[x.start_m[0], x.start_m[1], x.end_m[0], x.end_m[1]],
                        "faixa",
                    )?;
                    if (x.end_m[0] - x.start_m[0]).hypot(x.end_m[1] - x.start_m[1]) < 1.0e-3 {
                        return Err(format!("faixa '{}' sem comprimento", x.name));
                    }
                    if let Some(b) = x.edge_band_m {
                        positive(b, "largura da borda")?;
                    }
                    if let Some(a) = x.opening_trimmer_m2
                        && !(a.is_finite() && a >= 0.0)
                    {
                        return Err("reforço de abertura nulo ou positivo".into());
                    }
                }
                none(c.minimum_steel_ratio.error("taxa mínima", 0.0, 0.05))?;
                none(c.maximum_spacing_m.error("espaçamento máximo", 0.01, 1.0))?;
                none(c.maximum_neutral_axis.error("x/d máximo", 0.05, 1.0))?;
            }
            CheckKind::Punching(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                all([&c.surface_id], &s.surfaces, "superfície")?;
                all([&c.member_id], s.members, "barra")?;
                for v in c.column_size_m {
                    positive(v, "seção do pilar")?;
                }
                positive(c.face_effective_depth_m, "altura útil na face")?;
                count(c.perimeters.len(), 1, 20, "perímetros")?;
                unique(c.perimeters.iter().map(|p| p.name.as_str()), "perímetro")?;
                for p in &c.perimeters {
                    if !text(&p.name, 200) {
                        return Err("perímetro sem nome".into());
                    }
                    for v in p.loaded_size_m {
                        positive(v, "área carregada")?;
                    }
                    finite(&[p.distance_m], "distância")?;
                    if !(0.0..=20.0).contains(&p.distance_m) {
                        return Err("distância do perímetro de 0 a 20 m".into());
                    }
                    positive(p.effective_depth_m, "altura útil")?;
                    if !(p.steel_ratio.is_finite() && (0.0..=0.1).contains(&p.steel_ratio)) {
                        return Err("taxa de armadura de flexão de 0 a 0,1".into());
                    }
                }
                none(c.opening_reach_m.error("alcance das aberturas", 0.0, 100.0))?;
                for k in &c.moment_factor {
                    none(k.error("fração do momento", 0.0, 10.0))?;
                }
                none(
                    c.concrete
                        .coefficient
                        .error("coeficiente do concreto", 0.0, 10.0),
                )?;
                none(
                    c.concrete
                        .size_depth_m
                        .error("altura de referência", 0.0, 10.0),
                )?;
                none(
                    c.concrete
                        .size_maximum
                        .error("fator de tamanho máximo", 1.0, 10.0),
                )?;
                none(c.concrete.ratio_maximum.error("taxa máxima", 0.0, 0.1))?;
                none(c.strut_factor.error("fator da biela", 0.0, 2.0))?;
                if let Some(r) = &c.reinforcement {
                    positive(r.area_per_row_m2, "área por linha")?;
                    positive(r.radial_spacing_m, "espaçamento radial")?;
                    if !(r.angle_deg.is_finite() && (30.0..=90.0).contains(&r.angle_deg)) {
                        return Err("ângulo da armadura de punção de 30° a 90°".into());
                    }
                    none(r.concrete_factor.error("parcela do concreto", 0.0, 2.0))?;
                    none(r.steel_factor.error("parcela do aço", 0.0, 10.0))?;
                    none(r.maximum_stress_pa.error("tensão máxima", 1.0e6, 1.0e9))?;
                }
            }
            CheckKind::Cracking(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id, &c.sustained_rule_id], &s.rules, "regra")?;
                match &c.target {
                    CrackingTarget::Members {
                        member_ids,
                        section,
                    } => {
                        count(member_ids.len(), 1, 50, "barras")?;
                        unique(member_ids, "barra")?;
                        all(member_ids, s.members, "barra")?;
                        count(section.outline_m.len(), 3, 200, "vértices")?;
                        count(section.bars.len(), 1, 200, "barras de aço")?;
                        for b in &section.bars {
                            finite(&[b.y_m, b.z_m], "posição da barra")?;
                            positive(b.diameter_m, "bitola")?;
                        }
                    }
                    CrackingTarget::SlabStrip {
                        surface_id,
                        reinforcement_angle_deg,
                        strip,
                        positive_z,
                        negative_z,
                    } => {
                        all([surface_id], &s.surfaces, "superfície")?;
                        if !(reinforcement_angle_deg.is_finite()
                            && (-90.0..=90.0).contains(reinforcement_angle_deg))
                        {
                            return Err("ângulo da armadura de −90° a 90°".into());
                        }
                        if !text(&strip.name, 200) {
                            return Err("faixa sem nome".into());
                        }
                        finite(
                            &[
                                strip.start_m[0],
                                strip.start_m[1],
                                strip.end_m[0],
                                strip.end_m[1],
                            ],
                            "faixa",
                        )?;
                        let length = (strip.end_m[0] - strip.start_m[0])
                            .hypot(strip.end_m[1] - strip.start_m[1]);
                        if length < 0.01 {
                            return Err("faixa com menos de 1 cm".into());
                        }
                        if strip.edge_band_m.is_some() || strip.opening_trimmer_m2.is_some() {
                            return Err("faixa de borda e reforço de abertura pertencem à verificação de laje".into());
                        }
                        for l in [positive_z, negative_z] {
                            positive(l.effective_depth_m, "altura útil")?;
                            let Some(b) = &l.provided else {
                                return Err(
                                    "a fissuração pede as barras adotadas nas duas faces".into()
                                );
                            };
                            positive(b.diameter_m, "bitola")?;
                            positive(b.spacing_m, "espaçamento")?;
                            if b.spacing_m < b.diameter_m {
                                return Err("espaçamento menor que a bitola".into());
                            }
                        }
                    }
                }
                none(
                    c.creep_coefficient
                        .error("coeficiente de fluência", 0.0, 10.0),
                )?;
                none(c.shrinkage_strain.error("retração livre", -0.01, 0.01))?;
                // Coeficiente nulo anularia a abertura ou dividiria por zero.
                let w = &c.width;
                let tiny = 1.0e-9;
                none(w.c1.error("c1", tiny, 1000.0))?;
                none(w.c2.error("c2", tiny, 1000.0))?;
                none(w.c3.error("c3", 0.0, 1000.0))?;
                none(w.c4.error("c4", 0.0, 1000.0))?;
                if w.c3.value + w.c4.value <= 0.0 {
                    return Err("c3 + c4 precisa ser positivo".into());
                }
                none(w.bond.error("coeficiente de aderência", tiny, 10.0))?;
                none(
                    w.region_diameters
                        .error("região de envolvimento", tiny, 100.0),
                )?;
                none(c.width_limit_m.error("abertura limite", tiny, 0.01))?;
                none(
                    c.concrete_stress_factor
                        .error("fator de tensão do concreto", 0.0, 2.0),
                )?;
                none(
                    c.steel_stress_factor
                        .error("fator de tensão do aço", 0.0, 2.0),
                )?;
            }
            CheckKind::Wall(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                all([&c.surface_id], &s.surfaces, "superfície")?;
                count(c.cuts.len(), 1, 50, "cortes")?;
                unique(c.cuts.iter().map(|k| k.name.as_str()), "corte")?;
                for k in &c.cuts {
                    if !text(&k.name, 200) {
                        return Err("corte sem nome".into());
                    }
                    finite(
                        &[k.start_m[0], k.start_m[1], k.end_m[0], k.end_m[1]],
                        "corte",
                    )?;
                    let length = (k.end_m[0] - k.start_m[0]).hypot(k.end_m[1] - k.start_m[1]);
                    if length < 0.01 {
                        return Err("corte com menos de 1 cm".into());
                    }
                    count(k.bars.len(), 1, 500, "barras")?;
                    for b in &k.bars {
                        finite(&[b.position_m, b.offset_m], "posição da barra")?;
                        positive(b.diameter_m, "bitola")?;
                    }
                    if !(k.horizontal_steel_ratio.is_finite()
                        && (0.0..=0.1).contains(&k.horizontal_steel_ratio))
                    {
                        return Err("taxa horizontal de 0 a 0,1".into());
                    }
                    none(k.effective_height_m.error("altura efetiva", 0.01, 100.0))?;
                    if !(k.horizontal_diameter_m.is_finite()
                        && (0.0..0.1).contains(&k.horizontal_diameter_m))
                    {
                        return Err("bitola horizontal de 0 a 0,1 m".into());
                    }
                }
                none(c.slenderness_limit.error("esbeltez limite", 1.0, 1000.0))?;
                none(c.local_second_order_limit.error(
                    "esbeltez sem segunda ordem local",
                    1.0,
                    1000.0,
                ))?;
                none(
                    c.shear_concrete_pa
                        .error("parcela do concreto ao cortante", 0.0, 1.0e8),
                )?;
                none(
                    c.shear_length_factor
                        .error("fator do comprimento", 0.01, 1.0),
                )?;
                none(c.strut_factor.error("fator da biela", 0.01, 2.0))?;
                none(
                    c.edge_stress_factor
                        .error("fator de tensão de borda", 0.01, 2.0),
                )?;
                none(
                    c.minimum_eccentricity_m
                        .error("excentricidade mínima", 0.0, 1.0),
                )?;
                none(
                    c.maximum_bar_spacing_m
                        .error("espaçamento máximo das barras", 0.01, 10.0),
                )?;
            }
            CheckKind::BeamDetailing(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                count(c.spans.len(), 1, 50, "vãos")?;
                all(c.spans.iter().map(|x| &x.member_id), s.members, "barra")?;
                unique(c.spans.iter().map(|x| x.member_id), "barra do vão")?;
                for x in &c.spans {
                    count(x.outline_m.len(), 3, 200, "contorno")?;
                    finite(&x.outline_m.concat(), "vértice")?;
                    positive(x.web_width_m, "largura da alma")?;
                }
                detail_bars(&c.lines, &c.bars, 0.0)?;
                count(c.stirrups.len(), 1, 200, "trechos de estribos")?;
                for z in &c.stirrups {
                    if !(z.start_m >= 0.0 && z.end_m > z.start_m && z.end_m.is_finite()) {
                        return Err("trecho de estribos com início e fim crescentes".into());
                    }
                    none(z.stirrups.error())?;
                }
                let mut zones: Vec<&StirrupZone> = c.stirrups.iter().collect();
                zones.sort_by(|a, b| a.start_m.total_cmp(&b.start_m));
                if zones.windows(2).any(|w| w[1].start_m < w[0].end_m) {
                    return Err("trechos de estribos sobrepostos".into());
                }
                all(c.supports.iter().map(|x| &x.node_id), s.nodes, "nó")?;
                unique(c.supports.iter().map(|x| x.node_id), "apoio")?;
                for x in &c.supports {
                    positive(x.width_m, "largura do apoio")?;
                }
                none(c.shear.error())?;
                none(c.torsion.as_ref().and_then(TorsionModel::error))?;
                none(c.bond_strength_pa.error("aderência", 1.0e5, 2.0e7))?;
                none(c.hook_factor.error("fator de gancho", 0.1, 1.0))?;
                none(c.lap_factor.error("fator de transpasse", 1.0, 5.0))?;
                none(
                    c.minimum_hook_diameters
                        .error("extensão mínima do gancho", 0.0, 50.0),
                )?;
                none(
                    c.lap_region_factor
                        .error("alcance da região de emendas", 0.0, 5.0),
                )?;
                none(c.maximum_lapped_fraction.error("fração emendada", 0.0, 1.0))?;
                none(c.clear_spacing_m.error("espaçamento livre", 0.001, 0.5))?;
                none(c.maximum_stirrup_spacing_m.error(
                    "espaçamento máximo de estribos",
                    0.01,
                    1.0,
                ))?;
                none(
                    c.minimum_support_anchorage_m
                        .error("ancoragem mínima no apoio", 0.0, 2.0),
                )?;
                none(
                    c.steel_density_kg_m3
                        .error("massa específica do aço", 7000.0, 8500.0),
                )?;
            }
            CheckKind::ColumnDetailing(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                count(c.segments.len(), 1, 50, "trechos")?;
                all(c.segments.iter().map(|x| &x.member_id), s.members, "barra")?;
                unique(c.segments.iter().map(|x| x.member_id), "barra do trecho")?;
                for x in &c.segments {
                    count(x.outline_m.len(), 3, 200, "contorno")?;
                    finite(&x.outline_m.concat(), "vértice")?;
                    if !convex(&x.outline_m) {
                        return Err("contorno do pilar convexo, sem vértices repetidos".into());
                    }
                    positive(x.effective_length_m, "comprimento equivalente")?;
                }
                detail_bars(&c.lines, &c.bars, -5.0)?;
                count(c.ties.len(), 1, 200, "trechos de estribos")?;
                for z in &c.ties {
                    if !(z.start_m >= 0.0 && z.end_m > z.start_m && z.end_m.is_finite()) {
                        return Err("trecho de estribos com início e fim crescentes".into());
                    }
                    if !(0.004..=0.025).contains(&z.diameter_m) {
                        return Err("bitola de estribo de 4 a 25 mm".into());
                    }
                    if !(z.spacing_m.is_finite() && (0.02..=1.0).contains(&z.spacing_m)) {
                        return Err("espaçamento de estribos de 0,02 a 1 m".into());
                    }
                    if !(z.hooks_m.is_finite() && (0.0..=1.0).contains(&z.hooks_m)) {
                        return Err("ganchos do estribo de 0 a 1 m".into());
                    }
                    count(z.path_m.len(), 3, 100, "vértices do estribo")?;
                    finite(&z.path_m.concat(), "vértice do estribo")?;
                    if !convex(&z.path_m) {
                        return Err("estribo convexo, sem vértices repetidos".into());
                    }
                    count(z.cross_ties_m.len(), 0, 50, "grampos")?;
                    for t in &z.cross_ties_m {
                        finite(&t.concat(), "grampo")?;
                        positive((t[1][0] - t[0][0]).hypot(t[1][1] - t[0][1]), "grampo")?;
                    }
                }
                let mut zones: Vec<&TieZone> = c.ties.iter().collect();
                zones.sort_by(|a, b| a.start_m.total_cmp(&b.start_m));
                if zones.windows(2).any(|w| w[1].start_m < w[0].end_m) {
                    return Err("trechos de estribos sobrepostos".into());
                }
                count(c.joints.len(), 0, 50, "nós")?;
                all(c.joints.iter().map(|x| &x.node_id), s.nodes, "nó")?;
                unique(c.joints.iter().map(|x| x.node_id), "nó")?;
                for j in &c.joints {
                    positive(j.below_m, "altura do nó abaixo")?;
                    if !(j.above_m.is_finite() && j.above_m >= 0.0) {
                        return Err("altura do nó acima não negativa".into());
                    }
                    count(j.bars.len(), 0, 200, "barras no nó")?;
                    unique(j.bars.iter().map(|b| b.name.as_str()), "barra no nó")?;
                    for b in &j.bars {
                        if !text(&b.name, 200) {
                            return Err("barra no nó sem nome".into());
                        }
                        finite(&[b.lateral_m, b.elevation_m], "barra no nó")?;
                        if !(0.005..=0.05).contains(&b.diameter_m) {
                            return Err("bitola de 5 a 50 mm".into());
                        }
                        if !(b.hook_m.is_finite() && (0.0..=2.0).contains(&b.hook_m)) {
                            return Err("gancho com extensão de 0 a 2 m".into());
                        }
                        if b.elevation_m < -j.below_m || b.elevation_m > j.above_m {
                            return Err(format!("barra '{}' fora da altura do nó", b.name));
                        }
                    }
                }
                none(c.bond_strength_pa.error("aderência", 1.0e5, 2.0e7))?;
                none(c.hook_factor.error("fator de gancho", 0.1, 1.0))?;
                none(
                    c.minimum_hook_diameters
                        .error("extensão mínima do gancho", 0.0, 50.0),
                )?;
                none(c.lap_factor.error("fator de transpasse", 1.0, 5.0))?;
                none(c.clear_spacing_m.error("espaçamento livre", 0.001, 0.5))?;
                none(
                    c.maximum_tie_spacing_m
                        .error("espaçamento máximo de estribos", 0.01, 1.0),
                )?;
                none(
                    c.tie_spacing_side_factor
                        .error("fator do menor lado", 0.1, 5.0),
                )?;
                none(
                    c.tie_spacing_bar_factor
                        .error("fator da menor bitola", 1.0, 50.0),
                )?;
                none(
                    c.minimum_tie_ratio
                        .error("bitola relativa do estribo", 0.0, 1.0),
                )?;
                none(
                    c.restrained_distance_m
                        .error("distância ao canto do estribo", 0.0, 1.0),
                )?;
                none(c.minimum_steel_ratio.error("taxa mínima", 0.0, 0.1))?;
                none(c.maximum_steel_ratio.error("taxa máxima", 0.001, 0.2))?;
                none(
                    c.neglect_slenderness
                        .error("esbeltez de dispensa", 1.0, 200.0),
                )?;
                none(
                    c.minimum_eccentricity_m
                        .error("excentricidade mínima", 0.0, 0.5),
                )?;
                none(c.minimum_eccentricity_factor.error(
                    "fator da excentricidade mínima",
                    0.0,
                    1.0,
                ))?;
                none(
                    c.steel_density_kg_m3
                        .error("massa específica do aço", 7000.0, 8500.0),
                )?;
            }
            CheckKind::SurfaceDetailing(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                count(c.surfaces.len(), 1, 20, "superfícies")?;
                all(
                    c.surfaces.iter().map(|x| &x.surface_id),
                    &s.surfaces,
                    "superfície",
                )?;
                unique(c.surfaces.iter().map(|x| x.surface_id), "superfície")?;
                for x in &c.surfaces {
                    finite(&[x.reinforcement_angle_deg], "ângulo da armadura")?;
                    if x.reinforcement_angle_deg.abs() > 90.0 {
                        return Err("ângulo da armadura de −90° a 90°".into());
                    }
                    count(x.strips.len(), 0, 200, "faixas")?;
                    unique(x.strips.iter().map(|k| k.name.as_str()), "faixa")?;
                    for k in &x.strips {
                        if !text(&k.name, 200) {
                            return Err("faixa sem nome".into());
                        }
                        finite(
                            &[k.start_m[0], k.start_m[1], k.end_m[0], k.end_m[1]],
                            "faixa",
                        )?;
                        if (k.end_m[0] - k.start_m[0]).hypot(k.end_m[1] - k.start_m[1]) < 1.0e-3 {
                            return Err(format!("faixa '{}' sem comprimento", k.name));
                        }
                        if k.start_m.iter().chain(&k.end_m).any(|x| x.abs() > FAR) {
                            return Err(format!("faixa '{}': coordenadas até 10 km", k.name));
                        }
                        if let Some(b) = k.edge_band_m {
                            positive(b, "largura da borda")?;
                        }
                        if k.opening_trimmer_m2.is_some() {
                            return Err(format!(
                                "faixa '{}': no detalhamento o reforço de abertura vem das barras, sem valor declarado",
                                k.name
                            ));
                        }
                    }
                }
                count(c.bar_sets.len(), 1, 500, "conjuntos de barras")?;
                count(c.punching_sets.len(), 0, 50, "conjuntos de punção")?;
                unique(
                    c.bar_sets
                        .iter()
                        .map(|b| b.name.as_str())
                        .chain(c.punching_sets.iter().map(|p| p.name.as_str())),
                    "conjunto",
                )?;
                for b in &c.bar_sets {
                    if !text(&b.name, 200) {
                        return Err("conjunto sem nome".into());
                    }
                    if b.surface >= c.surfaces.len() {
                        return Err(format!("conjunto '{}' em superfície inexistente", b.name));
                    }
                    if !(0.004..=0.05).contains(&b.diameter_m) {
                        return Err("bitola de 4 a 50 mm".into());
                    }
                    if !(b.spacing_m.is_finite()
                        && b.spacing_m >= 2.0 * b.diameter_m
                        && b.spacing_m <= 1.0)
                    {
                        return Err(format!(
                            "conjunto '{}': espaçamento de duas bitolas a 1 m",
                            b.name
                        ));
                    }
                    count(b.region_m.len(), 3, 100, "vértices da região")?;
                    finite(&b.region_m.concat(), "vértice da região")?;
                    if b.region_m.concat().iter().any(|x| x.abs() > FAR) {
                        return Err(format!(
                            "conjunto '{}': coordenadas da região até 10 km",
                            b.name
                        ));
                    }
                    let (lo, hi) = b.region_m.iter().fold(
                        ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]),
                        |(l, h), p| {
                            (
                                [l[0].min(p[0]), l[1].min(p[1])],
                                [h[0].max(p[0]), h[1].max(p[1])],
                            )
                        },
                    );
                    if (hi[0] - lo[0]).hypot(hi[1] - lo[1]) / b.spacing_m > MAX_LINES {
                        return Err(format!(
                            "conjunto '{}': linhas demais (diagonal da região sobre o espaçamento acima de {MAX_LINES})",
                            b.name
                        ));
                    }
                    if !convex(&b.region_m) {
                        return Err(format!(
                            "conjunto '{}': região convexa, sem vértices repetidos",
                            b.name
                        ));
                    }
                    if let Some(next) = &b.continues {
                        let Some(other) = c.bar_sets.iter().find(|o| o.name == *next) else {
                            return Err(format!(
                                "conjunto '{}' continua em conjunto inexistente '{next}'",
                                b.name
                            ));
                        };
                        if other.surface == b.surface {
                            return Err(format!(
                                "conjunto '{}' continua na mesma superfície",
                                b.name
                            ));
                        }
                    }
                }
                for p in &c.punching_sets {
                    if !text(&p.name, 200) {
                        return Err("conjunto sem nome".into());
                    }
                    if p.surface >= c.surfaces.len() {
                        return Err(format!("conjunto '{}' em superfície inexistente", p.name));
                    }
                    if !(0.004..=0.05).contains(&p.diameter_m) {
                        return Err("bitola de 4 a 50 mm".into());
                    }
                    count(p.per_row, 1, 100, "barras por linha")?;
                    count(p.rows, 1, 50, "linhas de punção")?;
                    for (v, what) in [
                        (p.first_row_m, "primeira linha"),
                        (p.radial_spacing_m, "espaçamento radial"),
                        (p.height_m, "altura do conector"),
                    ] {
                        positive(v, what)?;
                        if v > 2.0 {
                            return Err(format!("{what} até 2 m"));
                        }
                    }
                    if !(p.angle_deg.is_finite() && p.angle_deg > 0.0 && p.angle_deg <= 90.0) {
                        return Err("ângulo dos conectores de 0° a 90°".into());
                    }
                }
                none(c.bond_strength_pa.error("aderência", 1.0e5, 2.0e7))?;
                none(c.maximum_spacing_m.error("espaçamento máximo", 0.01, 1.0))?;
                none(c.minimum_steel_ratio.error("taxa mínima", 0.0, 0.05))?;
                none(c.opening_reach_m.error("alcance da abertura", 0.0, 5.0))?;
                none(
                    c.steel_density_kg_m3
                        .error("massa específica do aço", 7000.0, 8500.0),
                )?;
                none(c.label_height_m.error("altura do rótulo", 0.001, 1.0))?;
                none(c.maximum_neutral_axis.error("x/d máximo", 0.05, 1.0))?;
                none(
                    c.punching_first_row_m
                        .error("primeira linha de punção máxima", 0.001, 2.0),
                )?;
            }
            CheckKind::StrutTie(c) => {
                all([&c.concrete_id], &s.concretes, "concreto")?;
                all([&c.rule_id], &s.rules, "regra")?;
                let f = &c.frame;
                finite(&[f.origin_m, f.u, f.v].concat(), "plano")?;
                let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
                if (dot(f.u, f.u) - 1.0).abs() > 1e-6
                    || (dot(f.v, f.v) - 1.0).abs() > 1e-6
                    || dot(f.u, f.v).abs() > 1e-6
                {
                    return Err("plano com u e v unitários e ortogonais".into());
                }
                positive(c.thickness_m, "espessura")?;
                count(c.outline.len(), 3, 200, "contorno")?;
                count(c.openings.len(), 0, 50, "aberturas")?;
                for r in std::iter::once(&c.outline).chain(&c.openings) {
                    count(r.len(), 3, 200, "vértices")?;
                    finite(&r.concat(), "vértice")?;
                }
                count(c.nodes.len(), 2, 200, "nós")?;
                count(c.members.len(), 1, 400, "barras")?;
                count(c.loads.len(), 1, 50, "cargas")?;
                unique(c.nodes.iter().map(|n| n.name.as_str()), "nó")?;
                unique(c.members.iter().map(|m| m.name.as_str()), "barra")?;
                let known = |n: &str| c.nodes.iter().any(|x| x.name == n);
                for n in &c.nodes {
                    if !text(&n.name, 200) {
                        return Err("nó sem nome".into());
                    }
                    finite(&n.position_m, "posição do nó")?;
                    if let Some(w) = n.bearing_width_m {
                        positive(w, "largura de apoio")?;
                    }
                    if let Some(StmSupport::Roller { direction }) = n.support {
                        finite(&direction, "direção do apoio")?;
                        if direction[0].hypot(direction[1]) == 0.0 {
                            return Err("direção de apoio nula".into());
                        }
                    }
                }
                for m in &c.members {
                    if !text(&m.name, 200) {
                        return Err("barra sem nome".into());
                    }
                    if !m.nodes.iter().all(|n| known(n)) || m.nodes[0] == m.nodes[1] {
                        return Err(format!("barra '{}' com nós inválidos", m.name));
                    }
                    match m.role {
                        StmRole::Strut => {
                            positive(m.width_m.unwrap_or(0.0), "largura da biela")?;
                            if m.shape.is_none() {
                                return Err(format!("biela '{}' sem forma", m.name));
                            }
                        }
                        StmRole::Tie => {
                            positive(m.steel_area_m2.unwrap_or(0.0), "área do tirante")?;
                            positive(m.bar_diameter_m.unwrap_or(0.0), "bitola do tirante")?;
                            for l in m.anchorage_m.iter().flatten() {
                                if !(l.is_finite() && *l >= 0.0) {
                                    return Err("ancoragem não negativa".into());
                                }
                            }
                        }
                    }
                }
                for l in &c.loads {
                    if !known(&l.node)
                        || l.couple_node
                            .as_deref()
                            .is_some_and(|n| !known(n) || n == l.node)
                    {
                        return Err("carga em nó inexistente".into());
                    }
                    match &l.source {
                        StmSource::MemberEnd { member_id, .. } => {
                            all([member_id], s.members, "barra analítica")?;
                            if c.region_members.contains(member_id) {
                                return Err("barra da própria região usada como carga".into());
                            }
                        }
                        StmSource::Support { node_id } => all([node_id], s.nodes, "nó analítico")?,
                    }
                }
                unique(
                    c.loads.iter().map(|l| format!("{:?}", l.source)),
                    "origem de carga",
                )?;
                all(&c.region_members, s.members, "barra da região")?;
                for n in &c.nodes {
                    if !c.members.iter().any(|m| m.nodes.contains(&n.name)) {
                        return Err(format!("nó '{}' sem barra do modelo", n.name));
                    }
                }
                polygon_error(&c.outline, &c.openings)?;
                none(
                    c.balance_tolerance
                        .error("tolerância de equilíbrio", 0.0, 0.2),
                )?;
                none(c.minimum_anchorage[0].error("ancoragem mínima, fração", 0.0, 1.0))?;
                none(c.minimum_anchorage[1].error("ancoragem mínima, bitolas", 0.0, 50.0))?;
                none(c.minimum_anchorage[2].error("ancoragem mínima, comprimento", 0.0, 1.0))?;
                none(
                    c.strut_factor_prismatic
                        .error("fator da biela prismática", 0.01, 1.5),
                )?;
                none(
                    c.strut_factor_bottle
                        .error("fator da biela em garrafa", 0.01, 1.5),
                )?;
                none(c.node_factor_ccc.error("fator do nó CCC", 0.01, 1.5))?;
                none(c.node_factor_cct.error("fator do nó CCT", 0.01, 1.5))?;
                none(c.node_factor_ctt.error("fator do nó CTT", 0.01, 1.5))?;
                none(c.bond_strength_pa.error("aderência", 1.0e3, 1.0e8))?;
                none(c.minimum_angle_deg.error("ângulo mínimo", 1.0, 89.0))?;
            }
        }
        Ok(())
    }

    pub fn concrete_id(&self) -> Option<Uuid> {
        match &self.kind {
            CheckKind::Deflection(c) => c.cracked.as_ref().map(|m| m.concrete_id),
            CheckKind::ConcreteSection(c) => Some(c.concrete_id),
            CheckKind::ConcreteBeam(c) => Some(c.concrete_id),
            CheckKind::ConcreteColumn(c) => Some(c.concrete_id),
            CheckKind::ConcreteSlab(c) => Some(c.concrete_id),
            CheckKind::Punching(c) => Some(c.concrete_id),
            CheckKind::Cracking(c) => Some(c.concrete_id),
            CheckKind::Wall(c) => Some(c.concrete_id),
            CheckKind::StrutTie(c) => Some(c.concrete_id),
            CheckKind::BeamDetailing(c) => Some(c.concrete_id),
            CheckKind::ColumnDetailing(c) => Some(c.concrete_id),
            CheckKind::SurfaceDetailing(c) => Some(c.concrete_id),
            _ => None,
        }
    }
}
