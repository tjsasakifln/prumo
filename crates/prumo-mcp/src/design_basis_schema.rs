//! Public metadata for `edit_design_basis` and `prumo.design.run` (PRU-030 to
//! PRU-045). Validation remains in the domain and in the service.
use serde_json::{Value, json};

pub(super) fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}
/// Externally tagged variant: `{"name": {...}}`.
pub(super) fn variant(name: &str, properties: Value, required: &[&str]) -> Value {
    object(json!({name:object(properties, required)}), &[name])
}
fn operation(name: &str, mut properties: Value, required: &[&str]) -> Value {
    properties["operation"] = json!({"type":"string","const":name});
    let mut fields = vec!["operation"];
    fields.extend_from_slice(required);
    object(properties, &fields)
}
pub(super) fn list(item: Value, min: usize, max: usize) -> Value {
    json!({"type":"array","minItems":min,"maxItems":max,"items":item})
}
pub(super) fn id() -> Value {
    json!({"type":"string","format":"uuid"})
}
pub(super) fn text() -> Value {
    json!({"type":"string","minLength":1,"maxLength":2000})
}
pub(super) fn number() -> Value {
    json!({"type":"number"})
}
pub(super) fn positive() -> Value {
    json!({"type":"number","exclusiveMinimum":0})
}
pub(super) fn vector(n: usize) -> Value {
    list(number(), n, n)
}
pub(super) fn one_of(names: &[&str]) -> Value {
    json!({"type":"string","enum":names})
}
/// One entry per wind direction, each named once.
fn by_direction(field: &str, value: Value) -> Value {
    list(
        object(
            json!({"direction":text(),field:value}),
            &["direction", field],
        ),
        1,
        72,
    )
}
pub(super) fn origin() -> Value {
    object(
        json!({"source":text(),"justification":text()}),
        &["source", "justification"],
    )
}
pub(super) fn reference() -> Value {
    object(
        json!({"norm":text(),"edition":text(),"item":text(),"condition":text(),"informed_by":text()}),
        &["norm", "edition", "item", "condition", "informed_by"],
    )
}
pub(super) fn coefficient() -> Value {
    let mut value = object(
        json!({"value":number(),"reference":reference()}),
        &["value", "reference"],
    );
    value["description"] = json!(
        "Valor lido pelo usuário num exemplar autorizado, com norma, edição, item, condição e quem informou. O Prumo não fornece valores normativos."
    );
    value
}
fn category() -> Value {
    one_of(&[
        "self_weight",
        "permanent_finish",
        "partition",
        "permanent_equipment",
        "occupancy",
        "storage",
        "variable_equipment",
        "temperature",
        "shrinkage",
        "settlement",
        "liquid",
        "soil",
        "erection",
        "wind",
        "seismic",
        "exceptional",
    ])
}
fn duration() -> Value {
    one_of(&["permanent", "long", "medium", "short", "instantaneous"])
}
fn review() -> Value {
    object(
        json!({"responsible":text(),"justification":text()}),
        &["responsible", "justification"],
    )
}
fn reference_to(name: &str) -> Value {
    object(json!({ name: id() }), &[name])
}

fn action() -> Value {
    let v3 = vector(3);
    let local = vector(2);
    let loads = json!({"oneOf":[
        variant("self_weight", json!({}), &[]),
        json!({"type":"object","additionalProperties":false,"required":["nodal_action"],"properties":{"nodal_action":reference_to("action_id")}}),
        json!({"type":"object","additionalProperties":false,"required":["fire"],"properties":{"fire":reference_to("check_id")}}),
        variant("area", json!({"surface_id":id(),"pressure_pa":number(),"direction":v3,"region_m":list(local.clone(),3,512)}), &["surface_id","pressure_pa","direction"]),
        variant("surface_line", json!({"surface_id":id(),"start_m":local,"end_m":local,"start_n_per_m":v3,"end_n_per_m":v3}), &["surface_id","start_m","end_m","start_n_per_m","end_n_per_m"]),
        variant("surface_point", json!({"surface_id":id(),"point_m":local,"force_n":v3}), &["surface_id","point_m","force_n"]),
        variant("member_line", json!({"member_id":id(),"start_m":number(),"end_m":number(),"eccentricity_m":v3,"start_n_per_m":v3,"end_n_per_m":v3}), &["member_id","start_m","end_m","start_n_per_m","end_n_per_m"]),
        variant("member_point", json!({"member_id":id(),"distance_m":number(),"eccentricity_m":v3,"force_n":v3}), &["member_id","distance_m","force_n"]),
        variant("wall_on_surface", json!({"wall_id":id(),"surface_id":id()}), &["wall_id","surface_id"]),
        variant("wall_on_member", json!({"wall_id":id(),"member_id":id()}), &["wall_id","member_id"]),
        variant("member_temperature", json!({"member_id":id(),"uniform_k":number(),"gradient_y_k_per_m":number(),"gradient_z_k_per_m":number(),"expansion_per_k":number()}), &["member_id","uniform_k","gradient_y_k_per_m","gradient_z_k_per_m"]),
        variant("member_strain", json!({"member_id":id(),"axial_strain":number(),"curvature_y_per_m":number(),"curvature_z_per_m":number()}), &["member_id","axial_strain","curvature_y_per_m","curvature_z_per_m"]),
        variant("settlement", json!({"support_id":id(),"dof":one_of(&["ux","uy","uz","rx","ry","rz"]),"value":number()}), &["support_id","dof","value"]),
        variant("wind", json!({"wind_id":id(),"direction":text(),"internal":text()}), &["wind_id","direction","internal"]),
        variant("seismic_static", json!({"seismic_id":id(),"direction":one_of(&["x","y"]),"positive":{"type":"boolean"},"torsion":one_of(&["none","positive","negative"]),"period_s":positive(),"period_origin":origin()}), &["seismic_id","direction","positive","torsion","period_s","period_origin"]),
    ]});
    let status = json!({"oneOf":[
        variant("suggested", json!({}), &[]),
        variant("confirmed", json!({"responsible":text()}), &["responsible"]),
    ],"description":"Valor sugerido bloqueia a análise até ser confirmado com o responsável identificado. Um agente não confirma em nome de outra pessoa."});
    object(
        json!({"name":text(),"category":category(),"variability":one_of(&["permanent","variable","exceptional"]),
            "duration":duration(),"origin":origin(),"status":status,
            "loads":list(loads,0,prumo_domain::design_basis::MAX_LOADS_PER_ACTION)}),
        &[
            "name",
            "category",
            "variability",
            "duration",
            "origin",
            "status",
            "loads",
        ],
    )
}

fn rule() -> Value {
    let factors = |properties: Value, required: &[&str]| list(object(properties, required), 0, 64);
    object(
        json!({"name":text(),
            "kind":one_of(&["ultimate_normal","ultimate_transient","ultimate_exceptional","service_quasi_permanent","service_frequent","service_rare"]),
            "permanent_grouping":one_of(&["together","independent"]),
            "permanent":factors(json!({"category":category(),"unfavourable":coefficient(),"favourable":coefficient()}), &["category","unfavourable","favourable"]),
            "variable":factors(json!({"category":category(),"durations":list(duration(),0,5),"leading":list(coefficient(),1,6),"companion":list(coefficient(),1,6)}), &["category","leading","companion"]),
            "exceptional":factors(json!({"category":category(),"factor":coefficient()}), &["category","factor"])}),
        &[
            "name",
            "kind",
            "permanent_grouping",
            "permanent",
            "variable",
        ],
    )
}

fn law() -> Value {
    let table = list(vector(2), 1, 200);
    let development = json!({"oneOf":[
        variant("exponential", json!({"time_constant_days":positive()}), &["time_constant_days"]),
        variant("hyperbolic", json!({"half_time_days":positive(),"exponent":positive()}), &["half_time_days","exponent"]),
    ]});
    object(
        json!({"id":text(),"modulus":table,"origin":origin(),
            "creep":object(json!({"reference_modulus_pa":positive(),"final_coefficient":number(),"age_factor":table,"development":development}), &["reference_modulus_pa","final_coefficient","age_factor","development"]),
            "shrinkage":object(json!({"final_strain":number(),"start_age_days":number(),"development":development}), &["final_strain","start_age_days","development"])}),
        &["id", "modulus", "origin"],
    )
}

fn stage_plan() -> Value {
    let ids = list(id(), 0, 50_000);
    let stage = object(
        json!({"name":text(),"time_days":number(),
            "activate_members":list(object(json!({"member_id":id(),"age_days":number(),"law_id":id()}), &["member_id","age_days"]),0,50_000),
            "remove_members":ids,"activate_supports":ids,"remove_supports":ids,
            "actions":list(object(json!({"action_id":id(),"factor":number(),"activated_only":{"type":"boolean"}}), &["action_id","factor"]),0,60),
            "steps_after":{"type":"integer","minimum":0,"maximum":prumo_solver::stages::MAX_INCREMENTS}}),
        &["name", "time_days", "steps_after"],
    );
    object(
        json!({"name":text(),"justification":text(),"stages":list(stage,1,prumo_solver::stages::MAX_STAGES),
            "end_time_days":number(),"step_grading":{"type":"number","minimum":1,"maximum":10}}),
        &[
            "name",
            "justification",
            "stages",
            "end_time_days",
            "step_grading",
        ],
    )
}

fn wind() -> Value {
    let profile = json!({"oneOf":[
        variant("table", json!({"points":list(vector(2),1,1000),"interpolation":one_of(&["stepped","linear"])}), &["points","interpolation"]),
        variant("power", json!({"coefficient":positive(),"exponent":number(),"reference_height_m":positive(),"minimum_height_m":positive(),"maximum_height_m":positive()}), &["coefficient","exponent","reference_height_m","minimum_height_m","maximum_height_m"]),
    ]});
    let pressure = json!({"oneOf":[
        variant("coefficient", json!({"value":coefficient()}), &["value"]),
        variant("measured", json!({"value":number(),"unit":one_of(&["pa","k_pa","kgf_per_m2"]),"origin":origin()}), &["value","unit","origin"]),
    ]});
    let level = object(
        json!({"node_id":id(),"bottom_m":number(),"top_m":number()}),
        &["node_id", "bottom_m", "top_m"],
    );
    let target = json!({"oneOf":[
        variant("surface", json!({"surface_id":id()}), &["surface_id"]),
        variant("member", json!({"member_id":id()}), &["member_id"]),
        variant("levels", json!({"levels":list(level,1,500)}), &["levels"]),
    ]});
    let zone = object(
        json!({"id":text(),"polygon_m":list(vector(3),3,100),
            "height_rule":{"oneOf":[variant("strips", json!({"height_m":positive()}), &["height_m"]),variant("reference", json!({"height_m":positive()}), &["height_m"])]},
            "external":by_direction("pressure", pressure),"internal_applies":{"type":"boolean"},"target":target}),
        &[
            "id",
            "polygon_m",
            "height_rule",
            "external",
            "internal_applies",
            "target",
        ],
    );
    let internal = object(
        json!({"id":text(),"permeability":text(),
            "dominant_opening":object(json!({"zone":text(),"area_m2":positive(),"description":text()}), &["zone","area_m2","description"]),
            "coefficients":by_direction("coefficient", coefficient())}),
        &["id", "permeability", "coefficients"],
    );
    let domain = object(
        json!({"minimum_frequency_hz":coefficient(),
            "natural_frequency":object(json!({"value_hz":positive(),"origin":origin()}), &["value_hz","origin"]),
            "technical_review":review()}),
        &["minimum_frequency_hz"],
    );
    object(
        json!({"name":text(),"basic_speed":coefficient(),"air_density_kg_per_m3":coefficient(),
            "factors":list(object(json!({"name":text(),"coefficient":coefficient()}), &["name","coefficient"]),0,20),
            "profile":profile,"profile_origin":origin(),"ground_z_m":number(),
            "directions":list(object(json!({"id":text(),"azimuth_deg":number(),"speed_factor":coefficient()}), &["id","azimuth_deg"]),1,72),
            "zones":list(zone,1,500),"internal":list(internal,1,20),"static_domain":domain}),
        &[
            "name",
            "basic_speed",
            "air_density_kg_per_m3",
            "factors",
            "profile",
            "profile_origin",
            "ground_z_m",
            "directions",
            "zones",
            "internal",
        ],
    )
}

fn seismic() -> Value {
    let all = |names: &[&str]| -> Value {
        let properties: serde_json::Map<String, Value> = names
            .iter()
            .map(|n| ((*n).to_owned(), coefficient()))
            .collect();
        object(Value::Object(properties), names)
    };
    let mut spectrum = all(&["ground", "plateau", "plateau_start_s", "plateau_end_s"]);
    spectrum["properties"]["displacement_start_s"] = coefficient();
    let mut system = all(&[
        "response_modification",
        "overstrength",
        "displacement_amplification",
    ]);
    system["properties"]["name"] = text();
    system["properties"]["ductility_requirements"] = list(text(), 0, 200);
    system["required"] = json!([
        "name",
        "response_modification",
        "overstrength",
        "displacement_amplification",
        "ductility_requirements"
    ]);
    let mut static_method = all(&[
        "period_coefficient",
        "period_exponent",
        "period_limit",
        "minimum_coefficient",
    ]);
    static_method["properties"]["distribution_exponent"] = list(list(coefficient(), 2, 2), 1, 20);
    static_method["required"] = json!([
        "period_coefficient",
        "period_exponent",
        "period_limit",
        "minimum_coefficient",
        "distribution_exponent"
    ]);
    let method = object(
        json!({"method":one_of(&["equivalent_static","response_spectrum","time_history"]),"regular_only":{"type":"boolean"},"maximum_period_s":coefficient(),"maximum_height_m":coefficient()}),
        &["method", "regular_only"],
    );
    let categories = object(
        json!({"name":text(),"up_to":coefficient(),"methods":list(method,0,3)}),
        &["name", "up_to", "methods"],
    );
    let storey = object(
        json!({"name":text(),"node_id":id(),"height_m":positive(),"mass_kg":positive(),"plan_m":list(positive(),2,2)}),
        &["name", "node_id", "height_m", "mass_kg", "plan_m"],
    );
    object(
        json!({"name":text(),"site_acceleration":coefficient(),"site_class":text(),"site_class_origin":origin(),
            "spectrum":spectrum,"importance":coefficient(),"system":system,"categories":list(categories,1,20),
            "storeys":list(storey,1,300),"mass_origin":origin(),"static_method":static_method,
            "accidental_eccentricity":coefficient(),"minimum_spectral_ratio":coefficient(),"drift_limit":coefficient(),
            "regularity":all(&["soft_storey_ratio","mass_ratio","torsion_ratio"])}),
        &[
            "name",
            "site_acceleration",
            "site_class",
            "site_class_origin",
            "spectrum",
            "importance",
            "system",
            "categories",
            "storeys",
            "mass_origin",
            "static_method",
            "accidental_eccentricity",
            "minimum_spectral_ratio",
            "drift_limit",
            "regularity",
        ],
    )
}

pub(super) fn design_basis_edit() -> Value {
    let put = |name: &str, field: &str, schema: Value| {
        operation(name, json!({"id":id(),field:schema}), &["id", field])
    };
    let group = object(
        json!({"name":text(),"kind":one_of(&["exclusive","together"]),"action_ids":list(id(),2,60)}),
        &["name", "kind", "action_ids"],
    );
    let scope = object(
        json!({"required":list(category(),0,16),"manual_self_weight":review()}),
        &["required"],
    );
    json!({"description":"Bases de cálculo do projeto. Ação: categoria, variabilidade, duração, origem e cargas em SI nos eixos de engenharia. Regra de combinação, vento e sismo: todo coeficiente com norma, edição, item, condição e quem informou.",
    "oneOf":[
        put("put_action", "action", action()),
        put("put_group", "group", group),
        put("put_rule", "rule", rule()),
        put("put_law", "law", law()),
        put("put_stage_plan", "plan", stage_plan()),
        put("put_wind", "wind", wind()),
        put("put_seismic", "seismic", seismic()),
        put("put_concrete", "concrete", super::checks_schema::concrete()),
        put("put_check", "check", super::checks_schema::check()),
        operation("set_scope", json!({"scope":scope}), &["scope"]),
        operation("remove", json!({"id":id()}), &["id"])
    ]})
}

/// `prumo.design.run`: one request, named by its kind.
pub(super) fn design_request() -> Value {
    let base = json!({"type":"object","description":"Opções da tradução comum, as mesmas de prumo.analysis.run sem expected_revision. As cargas vêm das ações cadastradas."});
    let modal_base = json!({"type":"object","description":"Opções comuns com `modal` preenchido, como em prumo.analysis.run."});
    let damping = json!({"type":"object","description":"Amortecimento com origem, como em prumo.analysis.run `dynamic.damping`."});
    let comfort = object(
        json!({"peak_acceleration_m_per_s2":positive(),"origin":origin()}),
        &["peak_acceleration_m_per_s2", "origin"],
    );
    let level = object(
        json!({"node_id":id(),"height_m":positive(),"drag_area_m2":number(),"mean_speed_m_per_s":positive(),"turbulence_rms_m_per_s":positive()}),
        &[
            "node_id",
            "height_m",
            "drag_area_m2",
            "mean_speed_m_per_s",
            "turbulence_rms_m_per_s",
        ],
    );
    let gust = object(
        json!({"name":text(),"air_density_kg_per_m3":positive(),"levels":list(level,1,200),"spectrum":one_of(&["von_karman","kaimal"]),
            "length_scale_m":positive(),"coherence_decay":number(),"damping_ratio":positive(),"duration_s":positive(),
            "wind_origin":origin(),"damping_origin":origin(),"comfort_limit":comfort}),
        &[
            "name",
            "air_density_kg_per_m3",
            "levels",
            "spectrum",
            "length_scale_m",
            "coherence_decay",
            "damping_ratio",
            "duration_s",
            "wind_origin",
            "damping_origin",
        ],
    );
    json!({"oneOf":[
        variant("combinations", json!({"base":base,"rule_ids":list(id(),0,200),"enumeration":one_of(&["full","optimised"])}), &[]),
        variant("stages", json!({"base":base,"plan_id":id()}), &["plan_id"]),
        variant("gust", json!({"base":modal_base,"azimuth_deg":number(),"gust":gust}), &["base","azimuth_deg","gust"]),
        variant("tunnel", json!({"base":modal_base,"content":{"type":"string","minLength":1,"description":"Texto do arquivo no formato prumo-tunel-1, nunca um caminho."},
            "channels":list(object(json!({"channel":text(),"node_id":id()}), &["channel","node_id"]),1,200),
            "substeps":{"type":"integer","minimum":1,"maximum":1000},"damping":damping,"comfort_node_id":id(),"comfort_limit":comfort}),
            &["base","content","channels","substeps","damping","comfort_node_id"]),
        variant("seismic", json!({"base":modal_base,"seismic_id":id(),"method":one_of(&["equivalent_static","response_spectrum","time_history"]),
            "damping":damping,"modal_combination":one_of(&["srss","cqc"])}), &["base","seismic_id","method"]),
        variant("checks", json!({"base":base,"check_ids":list(id(),0,200)}), &[])
    ]})
}
