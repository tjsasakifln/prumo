//! Public metadata for the concrete records, the checks (PRU-036 to PRU-045)
//! and `prumo.results.explore`. Validation remains in the domain.
use super::design_basis_schema::{
    coefficient, id, list, number, object, one_of, origin, positive, reference, text, variant,
    vector,
};
use serde_json::{Map, Value, json};

/// Object whose fields are all referenced coefficients.
fn coefficients(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|n| ((*n).to_owned(), coefficient()))
        .collect()
}
/// `required` coefficients, `optional` coefficients and other fields; a name
/// that ends in `?` is optional.
fn mixed(required: &[&str], optional: &[&str], others: Value) -> Value {
    let mut properties = coefficients(required);
    let mut names: Vec<String> = required.iter().map(|n| (*n).to_owned()).collect();
    properties.extend(coefficients(optional));
    for (k, v) in others.as_object().into_iter().flatten() {
        let name = k.trim_end_matches('?').to_owned();
        if name.len() == k.len() {
            names.push(name.clone());
        }
        properties.insert(name, v.clone());
    }
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":names})
}
fn boolean() -> Value {
    json!({"type":"boolean"})
}
fn material() -> Value {
    one_of(&["concrete", "steel", "timber", "generic"])
}
fn pair() -> Value {
    list(coefficient(), 2, 2)
}
fn ids(max: usize) -> Value {
    list(id(), 0, max)
}

pub(super) fn concrete() -> Value {
    let class = mixed(
        &[
            "minimum_fck_pa",
            "maximum_fck_pa",
            "mean_increment_pa",
            "partial_factor",
            "long_term_factor",
            "age_factor",
            "peak_strain",
            "ultimate_strain",
            "exponent",
            "service_modulus_pa",
            "tensile_strength_pa",
        ],
        &[],
        json!({"name":text(),"fck_pa":positive(),"fck_origin":origin(),"age_days":positive()}),
    );
    let steel = mixed(
        &["partial_factor", "modulus_pa", "ultimate_strain"],
        &[],
        json!({"name":text(),"fyk_pa":positive(),"fyk_origin":origin()}),
    );
    let durability = mixed(
        &["nominal_cover_m", "minimum_fck_pa", "maximum_water_cement"],
        &[],
        json!({"environment_class":text(),"class_origin":origin(),"design_life_years":positive(),"specified_water_cement":positive()}),
    );
    let code = mixed(
        &[],
        &[],
        json!({"norm":text(),"edition":text(),"amendments":text(),"verified_by":text()}),
    );
    mixed(
        &[],
        &[],
        json!({"name":text(),"code":code,"concrete":class,"steel":steel,"durability":durability}),
    )
}

fn bars() -> Value {
    list(
        mixed(
            &[],
            &[],
            json!({"y_m":number(),"z_m":number(),"diameter_m":positive()}),
        ),
        1,
        2_000,
    )
}
fn outline() -> Value {
    list(vector(2), 3, 400)
}
fn section() -> Value {
    mixed(
        &[],
        &[],
        json!({"outline_m":outline(),"openings_m?":list(outline(),0,100),"bars":bars()}),
    )
}

fn stability() -> Value {
    let kind = json!({"oneOf":[
        variant("global_moment", json!({}), &[]),
        variant("storey_ratio", json!({"frame_factor":coefficient()}), &["frame_factor"]),
        variant("stiffness_parameter", json!({}), &[]),
    ]});
    let indicator = mixed(
        &[
            "minimum_storeys",
            "sway_limit",
            "maximum",
            "amplification_factor",
        ],
        &[],
        json!({"name":text(),"kind":kind,"materials":list(material(),1,4),"allows_transfer":boolean()}),
    );
    mixed(
        &[],
        &["torsion_ratio"],
        json!({"rule_id":id(),"base_elevation_m":number(),
            "storeys":list(mixed(&[], &[], json!({"name":text(),"node_ids":list(id(),1,10_000)})),1,300),
            "indicators":list(indicator,1,10),"horizontal_action_ids":ids(60),"stiffness_hypothesis":text(),
            "drift?":mixed(&["maximum_ratio"], &[], json!({"rule_id":id()}))}),
    )
}

fn deflection() -> Value {
    let load = mixed(
        &["factor"],
        &[],
        json!({"action_id":id(),"sustained":boolean()}),
    );
    let step = mixed(
        &[],
        &[],
        json!({"name":text(),"time_days":number(),"loads":list(load,0,200)}),
    );
    let limit = mixed(
        &[],
        &["span_ratio", "absolute_m"],
        json!({"purpose":text(),"kind":one_of(&["total","total_less_camber","variable","incremental","differential","camber"]),"after_step?":text()}),
    );
    mixed(
        &[],
        &[],
        json!({"member_ids":list(id(),1,100),"support":one_of(&["both_ends","start_only","end_only"]),
            "combination_kind":one_of(&["service_quasi_permanent","service_frequent","service_rare"]),
            "steps":list(step,1,50),"end_time_days":number(),
            "cracked?":mixed(&["inertia_exponent"], &[], json!({"concrete_id":id(),"section":section(),"by_section":boolean()})),
            "deferred?":mixed(&["creep_factor","shrinkage_curvature"], &[], json!({"law_id":id(),"casting_day":number()})),
            "camber_m?":number(),"limits":list(limit,1,20)}),
    )
}

fn vibration() -> Value {
    let harmonic = mixed(
        &[],
        &[],
        json!({"order":{"type":"integer","minimum":1},"amplitude_n":positive(),"origin":origin()}),
    );
    mixed(
        &["damping_ratio", "maximum_acceleration_m_per_s2"],
        &["minimum_frequency_hz", "resonance_separation"],
        json!({"use_description":text(),"excited_node_id":id(),"measured_node_id":id(),"direction":vector(3),"harmonics":list(harmonic,1,20),"frequency_range_hz":vector(2)}),
    )
}

fn fatigue() -> Value {
    let detail = mixed(
        &[
            "reference_range_pa",
            "reference_cycles",
            "slope",
            "load_factor",
            "resistance_factor",
            "damage_limit",
        ],
        &["threshold_pa"],
        json!({"category":text(),"material":material()}),
    );
    let state = mixed(
        &[],
        &[],
        json!({"name":text(),"actions":list(mixed(&[], &[], json!({"action_id":id(),"factor":number()})),0,60)}),
    );
    mixed(
        &[],
        &[],
        json!({"member_id":id(),"position_m":number(),"point_m":vector(2),"detail":detail,"history":list(state,2,2_000),"repetitions":positive(),"history_origin":origin()}),
    )
}

fn table() -> Value {
    mixed(
        &[],
        &[],
        json!({"points":list(vector(2),1,200),"origin":origin()}),
    )
}
fn fire() -> Value {
    let curve = json!({"oneOf":[
        variant("logarithmic", json!({"initial_c":coefficient(),"amplitude_c":coefficient(),"rate_per_min":coefficient()}), &["initial_c","amplitude_c","rate_per_min"]),
        variant("table", json!({"points":list(vector(2),1,200),"origin":origin()}), &["points","origin"]),
    ]});
    let face = mixed(&["convection", "emissivity"], &[], json!({"curve":curve}));
    let slab = mixed(
        &[],
        &[],
        json!({"depth_m":positive(),"initial_c":number(),"conductivity":table(),"volumetric_heat":table(),"negative_face?":face,"positive_face?":face}),
    );
    let mut time = coefficient();
    time["description"] = json!(
        "Tempo requerido em minutos, lido pelo usuário para o enquadramento. O Prumo nunca o deduz da ocupação."
    );
    mixed(
        &["thermal_expansion_per_k"],
        &[],
        json!({"member_ids":list(id(),1,10_000),
            "classification?":mixed(&[], &[], json!({"occupancy":text(),"building_height_m":number(),"floor_area_m2":positive(),"origin":origin()})),
            "required_time_min?":time,"axis":one_of(&["y","z"]),"slab":slab,
            "hot_properties?":list(mixed(&[], &[], json!({"material":material(),"name":text(),"retained":table(),"reference":reference()})),0,50),
            "rule_id":id(),"normal_rule_id?":id()}),
    )
}

fn shear() -> Value {
    mixed(
        &[
            "strut_factor",
            "concrete_factor",
            "tensile_strength_pa",
            "strut_angle_deg",
            "lever_arm_ratio",
            "maximum_stirrup_stress_pa",
            "minimum_ratio",
            "spacing_change",
        ],
        &[],
        json!({"spacing_low":pair(),"spacing_high":pair()}),
    )
}
fn torsion() -> Value {
    let kind = json!({"oneOf":[
        variant("equilibrium", json!({}), &[]),
        variant("compatibility_neglected", json!({"justification":text(),"maximum_shear_ratio":coefficient()}), &["justification","maximum_shear_ratio"]),
    ]});
    mixed(
        &["strut_factor", "interaction_limit", "minimum_wall_ratio"],
        &["thin_wall_ratio"],
        json!({"kind":kind}),
    )
}
fn beam() -> Value {
    let stirrups = mixed(
        &[],
        &[],
        json!({"diameter_m":positive(),"legs":{"type":"integer","minimum":2,"maximum":20},"spacing_m":positive()}),
    );
    let stretch = mixed(
        &[],
        &[],
        json!({"name":text(),"member_id":id(),"start_m":number(),"end_m":positive(),"bars":bars(),"stirrups":stirrups}),
    );
    let opening = mixed(
        &[],
        &[],
        json!({"member_id":id(),"centre_m":positive(),"width_m":positive(),"height_m":positive()}),
    );
    mixed(
        &[
            "minimum_steel_ratio",
            "maximum_steel_ratio",
            "maximum_neutral_axis",
            "minimum_span_depth",
        ],
        &["effective_flange_m"],
        json!({"concrete_id":id(),"rule_id":id(),"outline_m":outline(),"web_width_m":positive(),"stretches":list(stretch,1,200),
            "redistribution?":list(mixed(&[], &[], json!({"node_id":id(),"factor":positive()})),0,200),
            "redistribution_limits?":mixed(&["minimum_factor"], &[], json!({"ductility":pair()})),
            "choice?":mixed(&["clear_spacing_m"], &[], json!({"diameters_m":list(positive(),1,20),"maximum_count":{"type":"integer","minimum":2,"maximum":40}})),
            "shear":shear(),"torsion?":torsion(),"openings?":list(opening,0,100),
            "opening_limits?":mixed(&["height_ratio","width_ratio","support_distance_ratio"], &[], json!({}))}),
    )
}
fn column() -> Value {
    let length = mixed(
        &[],
        &[],
        json!({"length_m":positive(),"hypothesis":text(),"reference":reference()}),
    );
    let limits = mixed(
        &[
            "neglect_slenderness",
            "maximum_slenderness",
            "minimum_steel_ratio",
            "maximum_steel_ratio",
        ],
        &[],
        json!({"minimum_eccentricity":pair()}),
    );
    let method = mixed(
        &[
            "numerator",
            "offset",
            "maximum",
            "shape",
            "maximum_slenderness",
        ],
        &[],
        json!({"uniform_moment":list(coefficient(),3,3)}),
    );
    mixed(
        &[],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"member_id":id(),
            "stretches":list(mixed(&[], &[], json!({"end_fraction":positive(),"section":section()})),1,20),
            "stirrup_diameter_m":number(),"restraint":one_of(&["between_nodes","fixed_at_start","fixed_at_end"]),"length_y":length,"length_z":length,"limits":limits,"curvature_method?":method,"refined":boolean(),
            "creep?":mixed(&["coefficient"], &[], json!({})),
            "locked_in?":mixed(&["factor"], &[], json!({"stage_plan_id":id()}))}),
    )
}
fn slab() -> Value {
    let spacing = mixed(
        &[],
        &[],
        json!({"diameter_m":positive(),"spacing_m":positive()}),
    );
    let layer = mixed(
        &[],
        &[],
        json!({"effective_depth_m":positive(),"provided?":spacing}),
    );
    let layers = mixed(
        &[],
        &[],
        json!({"positive_z_x":layer,"positive_z_y":layer,"negative_z_x":layer,"negative_z_y":layer}),
    );
    let point = list(number(), 2, 2);
    let strip = mixed(
        &[],
        &[],
        json!({"name":text(),"start_m":point,"end_m":point,"edge_band_m?":positive(),"opening_trimmer_m2?":number()}),
    );
    mixed(
        &[
            "minimum_steel_ratio",
            "maximum_spacing_m",
            "maximum_neutral_axis",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"surface_id":id(),"reinforcement_angle_deg":{"type":"number","minimum":-90,"maximum":90},
            "layers":layers,"strips":list(strip,1,200)}),
    )
}
fn wall() -> Value {
    let point = list(number(), 2, 2);
    let bar = mixed(
        &[],
        &[],
        json!({"position_m":number(),"offset_m":number(),"diameter_m":positive()}),
    );
    let cut = mixed(
        &["effective_height_m"],
        &[],
        json!({"name":text(),"start_m":point,"end_m":point,"bars":list(bar,1,500),
            "horizontal_steel_ratio":{"type":"number","minimum":0,"maximum":0.1},
            "horizontal_diameter_m":{"type":"number","minimum":0,"exclusiveMaximum":0.1}}),
    );
    mixed(
        &[
            "slenderness_limit",
            "local_second_order_limit",
            "shear_concrete_pa",
            "shear_length_factor",
            "strut_factor",
            "edge_stress_factor",
            "minimum_eccentricity_m",
            "maximum_bar_spacing_m",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"surface_id":id(),"cuts":list(cut,1,50),"cast_in_place_system":boolean()}),
    )
}
fn beam_detailing() -> Value {
    let point = list(number(), 2, 2);
    let span = mixed(
        &[],
        &[],
        json!({"member_id":id(),"outline_m":list(point.clone(), 3, 200),"web_width_m":positive()}),
    );
    let line = mixed(&[], &[], json!({"name":text(),"position_m":point}));
    let bar = mixed(
        &[],
        &[],
        json!({"line":text(),"diameter_m":positive(),"start_m":{"type":"number","minimum":0},"end_m":positive(),
            "hooks_m?":list(json!({"type":"number","minimum":0}), 2, 2)}),
    );
    let stirrups = mixed(
        &[],
        &[],
        json!({"diameter_m":positive(),"legs":{"type":"integer","minimum":2,"maximum":20},"spacing_m":positive()}),
    );
    let zone = mixed(
        &[],
        &[],
        json!({"start_m":{"type":"number","minimum":0},"end_m":positive(),"stirrups":stirrups}),
    );
    let width = mixed(&[], &[], json!({"node_id":id(),"width_m":positive()}));
    mixed(
        &[
            "bond_strength_pa",
            "hook_factor",
            "minimum_hook_diameters",
            "lap_factor",
            "lap_region_factor",
            "maximum_lapped_fraction",
            "clear_spacing_m",
            "maximum_stirrup_spacing_m",
            "minimum_support_anchorage_m",
            "steel_density_kg_m3",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"spans":list(span,1,50),"lines":list(line,1,100),"bars":list(bar,1,1000),
            "stirrups":list(zone,1,200),"supports":list(width,0,50),"shear":shear(),"torsion?":torsion()}),
    )
}
fn column_detailing() -> Value {
    let point = list(number(), 2, 2);
    let segment = mixed(
        &[],
        &[],
        json!({"member_id":id(),"outline_m":list(point.clone(), 3, 200),"effective_length_m":positive()}),
    );
    let line = mixed(&[], &[], json!({"name":text(),"position_m":point.clone()}));
    let bar = mixed(
        &[],
        &[],
        json!({"line":text(),"diameter_m":positive(),"start_m":{"type":"number","minimum":-5},"end_m":number(),
            "hooks_m?":list(json!({"type":"number","minimum":0}), 2, 2)}),
    );
    let tie = mixed(
        &[],
        &[],
        json!({"start_m":{"type":"number","minimum":0},"end_m":positive(),"diameter_m":positive(),"spacing_m":positive(),
            "path_m":list(point.clone(), 3, 100),"cross_ties_m?":list(list(point, 2, 2), 0, 50),"hooks_m?":{"type":"number","minimum":0}}),
    );
    let joint_bar = mixed(
        &[],
        &[],
        json!({"name":text(),"axis":one_of(&["y","z"]),"lateral_m":number(),"elevation_m":number(),"diameter_m":positive(),
            "ends_in_joint?":boolean(),"hook_m?":{"type":"number","minimum":0}}),
    );
    let joint = mixed(
        &[],
        &[],
        json!({"node_id":id(),"below_m":positive(),"above_m":{"type":"number","minimum":0},"bars":list(joint_bar,0,200)}),
    );
    mixed(
        &[
            "bond_strength_pa",
            "hook_factor",
            "minimum_hook_diameters",
            "lap_factor",
            "clear_spacing_m",
            "maximum_tie_spacing_m",
            "tie_spacing_side_factor",
            "tie_spacing_bar_factor",
            "minimum_tie_ratio",
            "restrained_distance_m",
            "minimum_steel_ratio",
            "maximum_steel_ratio",
            "neglect_slenderness",
            "minimum_eccentricity_m",
            "minimum_eccentricity_factor",
            "steel_density_kg_m3",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"segments":list(segment,1,50),"lines":list(line,1,100),"bars":list(bar,1,1000),
            "ties":list(tie,1,200),"joints":list(joint,0,50)}),
    )
}
fn surface_detailing() -> Value {
    let point = list(number(), 2, 2);
    let strip = mixed(
        &[],
        &[],
        json!({"name":text(),"start_m":point.clone(),"end_m":point.clone(),"edge_band_m?":positive()}),
    );
    let surface = mixed(
        &[],
        &[],
        json!({"surface_id":id(),"reinforcement_angle_deg":{"type":"number","minimum":-90,"maximum":90},
            "outer_direction":one_of(&["x","y"]),"strips?":list(strip,0,200)}),
    );
    let index = json!({"type":"integer","minimum":0});
    let role = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"main"}}},
        {"type":"object","additionalProperties":false,"required":["kind","opening"],"properties":{"kind":{"const":"opening"},"opening":index}}]});
    let set = mixed(
        &[],
        &[],
        json!({"name":text(),"surface":index,"face":one_of(&["+z","-z"]),"direction":one_of(&["x","y"]),
            "diameter_m":positive(),"spacing_m":positive(),"region_m":list(point, 3, 100),"role":role,"continues?":text()}),
    );
    let count = json!({"type":"integer","minimum":1});
    let studs = mixed(
        &[],
        &[],
        json!({"name":text(),"surface":index,"check_id":id(),"diameter_m":positive(),"per_row":count,"rows":count,
            "first_row_m":positive(),"radial_spacing_m":positive(),"height_m":positive(),
            "angle_deg":{"type":"number","exclusiveMinimum":0,"maximum":90}}),
    );
    mixed(
        &[
            "bond_strength_pa",
            "maximum_spacing_m",
            "minimum_steel_ratio",
            "opening_reach_m",
            "steel_density_kg_m3",
            "label_height_m",
            "maximum_neutral_axis",
            "punching_first_row_m",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"surfaces":list(surface,1,20),"bar_sets":list(set,1,500),
            "punching_sets?":list(studs,0,50)}),
    )
}
fn strut_tie() -> Value {
    let point = list(number(), 2, 2);
    let vector = list(number(), 3, 3);
    let ring = list(point.clone(), 3, 200);
    let frame = mixed(&[], &[], json!({"origin_m":vector,"u":vector,"v":vector}));
    let support = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"pin"}}},
        {"type":"object","additionalProperties":false,"required":["kind","direction"],"properties":{"kind":{"const":"roller"},"direction":point}}]});
    let node = mixed(
        &[],
        &[],
        json!({"name":text(),"position_m":point,"bearing_width_m?":positive(),"support?":support}),
    );
    let anchorage = json!({"type":["number","null"],"minimum":0});
    let member = mixed(
        &[],
        &[],
        json!({"name":text(),"nodes":list(text(),2,2),"role":one_of(&["strut","tie"]),"width_m?":positive(),
            "shape?":one_of(&["prismatic","bottle"]),"steel_area_m2?":positive(),"bar_diameter_m?":positive(),
            "anchorage_m?":list(anchorage,2,2)}),
    );
    let source = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","member_id","member_end"],
            "properties":{"kind":{"const":"member_end"},"member_id":id(),"member_end":one_of(&["start","end"])}},
        {"type":"object","additionalProperties":false,"required":["kind","node_id"],
            "properties":{"kind":{"const":"support"},"node_id":id()}}]});
    let load = mixed(
        &[],
        &[],
        json!({"node":text(),"source":source,"couple_node?":text()}),
    );
    mixed(
        &[
            "strut_factor_prismatic",
            "strut_factor_bottle",
            "node_factor_ccc",
            "node_factor_cct",
            "node_factor_ctt",
            "bond_strength_pa",
            "minimum_angle_deg",
            "balance_tolerance",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"frame":frame,"thickness_m":positive(),"outline":ring,
            "openings?":list(ring,0,50),"nodes":list(node,2,200),"members":list(member,1,400),"loads":list(load,1,50),
            "region_members?":list(id(),0,200),"minimum_anchorage":list(coefficient(),3,3)}),
    )
}
fn cracking() -> Value {
    let spacing = mixed(
        &[],
        &[],
        json!({"diameter_m":positive(),"spacing_m":positive()}),
    );
    let layer = mixed(
        &[],
        &[],
        json!({"effective_depth_m":positive(),"provided":spacing}),
    );
    let point = list(number(), 2, 2);
    let strip = mixed(
        &[],
        &[],
        json!({"name":text(),"start_m":point,"end_m":point,"edge_band_m?":positive(),"opening_trimmer_m2?":number()}),
    );
    let members = mixed(
        &[],
        &[],
        json!({"kind":{"const":"members"},"member_ids":list(id(),1,50),"section":section()}),
    );
    let slab_strip = mixed(
        &[],
        &[],
        json!({"kind":{"const":"slab_strip"},"surface_id":id(),"reinforcement_angle_deg":{"type":"number","minimum":-90,"maximum":90},
            "strip":strip,"positive_z":layer,"negative_z":layer}),
    );
    let width = mixed(
        &["c1", "c2", "c3", "c4", "bond", "region_diameters"],
        &[],
        json!({}),
    );
    mixed(
        &[
            "creep_coefficient",
            "shrinkage_strain",
            "width_limit_m",
            "concrete_stress_factor",
            "steel_stress_factor",
        ],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"sustained_rule_id":id(),"target":{"oneOf":[members, slab_strip]},"width":width}),
    )
}
fn punching() -> Value {
    let pair = list(positive(), 2, 2);
    let perimeter = mixed(
        &[],
        &[],
        json!({"name":text(),"loaded_size_m":pair,"distance_m":number(),"effective_depth_m":positive(),"steel_ratio":number(),"reinforced?":boolean()}),
    );
    let concrete = mixed(
        &[
            "coefficient",
            "size_depth_m",
            "size_maximum",
            "ratio_maximum",
        ],
        &[],
        json!({}),
    );
    let reinforcement = mixed(
        &["concrete_factor", "steel_factor", "maximum_stress_pa"],
        &[],
        json!({"area_per_row_m2":positive(),"radial_spacing_m":positive(),"angle_deg":number()}),
    );
    mixed(
        &["opening_reach_m", "strut_factor"],
        &[],
        json!({"concrete_id":id(),"rule_id":id(),"surface_id":id(),"member_id":id(),"member_end":one_of(&["start","end"]),
            "column_size_m":pair,"face_effective_depth_m":positive(),"perimeters":list(perimeter,1,20),
            "moment_factor":list(coefficient(),2,2),"concrete":concrete,"reinforcement?":reinforcement}),
    )
}

pub(super) fn check() -> Value {
    let one = |name: &str, schema: Value| object(json!({ name: schema }), &[name]);
    let forces = mixed(&[], &[], json!({"n":number(),"my":number(),"mz":number()}));
    let isolated = mixed(
        &[],
        &[],
        json!({"concrete_id":id(),"section":section(),"stirrup_diameter_m":number(),
            "demands":list(mixed(&[], &[], json!({"combination":text(),"forces":forces,"provenance":origin()})),1,1_000)}),
    );
    let loss = mixed(
        &["maximum_displacement_m"],
        &[],
        json!({"rule_id":id(),"removed_member_ids":ids(1_000),"removed_support_ids":ids(1_000),"method":reference()}),
    );
    let kind = json!({"oneOf":[
        one("stability", stability()),
        one("deflection", deflection()),
        one("vibration", vibration()),
        one("fatigue", fatigue()),
        one("fire", fire()),
        one("support_loss", loss),
        one("concrete_section", isolated),
        one("concrete_beam", beam()),
        one("concrete_column", column()),
        one("concrete_slab", slab()),
        one("punching", punching()),
        one("cracking", cracking()),
        one("wall", wall()),
        one("strut_tie", strut_tie()),
        one("beam_detailing", beam_detailing()),
        one("column_detailing", column_detailing()),
        one("surface_detailing", surface_detailing()),
    ]});
    mixed(&[], &[], json!({"name":text(),"kind":kind}))
}

pub(super) fn results_query() -> Value {
    let source = json!({"oneOf":[
        variant("combination", json!({"rule_id":id(),"combination":text()}), &[]),
        variant("stage", json!({"index":{"type":"integer","minimum":0}}), &["index"]),
    ]});
    json!({"source":source,
        "component":one_of(&["n","vy","vz","t","my","mz","shell_nx","shell_ny","shell_nxy","shell_mx","shell_my","shell_mxy"]),
        "member_ids":ids(50_000),"material":material(),"extreme":one_of(&["maximum","minimum"]),
        "cut":object(json!({"member_id":id(),"x_m":number()}), &["member_id","x_m"]),
        "deformation_scale":{"type":"number","minimum":0,"maximum":1.0e9},
        "check_state":one_of(&["satisfies","not_applicable","not_calculated","incomplete_data","out_of_domain","not_converged","does_not_satisfy"])})
}
