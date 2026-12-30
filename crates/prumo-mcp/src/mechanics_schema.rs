//! Public metadata for `edit_mechanics` (PRU-016). Validation remains in the domain.
use serde_json::{Value, json};

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}
fn tagged(tag: &str, value: &str, mut properties: Value, required: &[&str]) -> Value {
    properties[tag] = json!({"type":"string","const":value});
    let mut fields = vec![tag];
    fields.extend_from_slice(required);
    object(properties, &fields)
}
fn id() -> Value {
    json!({"type":"string","format":"uuid"})
}
fn text(max: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max})
}
fn six(item: Value) -> Value {
    json!({"type":"array","minItems":6,"maxItems":6,"items":item,
        "description":"Ordem ux, uy, uz, rx, ry, rz."})
}
fn stiffness() -> Value {
    object(
        json!({"value":{"type":"number","exclusiveMinimum":0},"unit":{"type":"string","enum":[
            "newton_per_metre","kilonewton_per_metre","kilonewton_per_millimetre",
            "newton_metre_per_radian","kilonewton_metre_per_radian"]}}),
        &["value", "unit"],
    )
}
fn template() -> Value {
    json!({"type":"string","enum":["fixed","pinned","roller","elastic_spring","unilateral","hinge","semi_rigid","rigid_link","custom"]})
}
fn point() -> Value {
    let vector = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}});
    object(
        json!({"values":vector,"unit":{"type":"string","enum":["metre","centimetre","millimetre"]}}),
        &["values", "unit"],
    )
}

pub(super) fn mechanics_edit() -> Value {
    let condition = json!({"oneOf":[
        tagged("kind","free",json!({}),&[]),
        tagged("kind","fixed",json!({}),&[]),
        tagged("kind","spring",json!({"stiffness":stiffness()}),&["stiffness"]),
        tagged("kind","unilateral",json!({"prevents":{"type":"string","enum":["positive","negative"]},
            "stiffness":{"oneOf":[{"type":"null"},stiffness()]}}),&["prevents","stiffness"])
    ]});
    let end_condition = json!({"oneOf":[
        tagged("kind","continuous",json!({}),&[]),
        tagged("kind","released",json!({}),&[]),
        tagged("kind","spring",json!({"stiffness":stiffness()}),&["stiffness"])
    ]});
    let rows = json!({"type":"array","minItems":3,"maxItems":3,"items":
        {"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}}});
    let frame = json!({"oneOf":[
        tagged("kind","engineering",json!({}),&[]),
        tagged("kind","rotated",json!({"rows":rows}),&["rows"])
    ]});
    let justification = text(prumo_domain::mechanics::MAX_JUSTIFICATION_CHARACTERS);
    let support = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),"node_id":id(),"frame":frame,
            "conditions":six(condition),"template":template(),"justification":justification}),
        &[
            "name",
            "node_id",
            "frame",
            "conditions",
            "template",
            "justification",
        ],
    );
    let release = object(
        json!({"member_id":id(),"end":{"type":"string","enum":["start","end"]},
            "conditions":six(end_condition),"template":template(),"justification":justification}),
        &[
            "member_id",
            "end",
            "conditions",
            "template",
            "justification",
        ],
    );
    let link = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),"master_node_id":id(),"slave_node_id":id(),
            "coupled":six(json!({"type":"boolean"})),"justification":justification}),
        &[
            "name",
            "master_node_id",
            "slave_node_id",
            "coupled",
            "justification",
        ],
    );
    let offset = object(
        json!({"member_id":id(),"start":point(),"end":point(),"justification":justification}),
        &["member_id", "start", "end", "justification"],
    );
    let dof = json!({"type":"string","enum":["ux","uy","uz","rx","ry","rz"]});
    let diaphragm = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),
            "kind":{"type":"string","enum":["rigid","flexible","semi_rigid"],
                "description":"rigid: ux, uy e rz dos nós seguem o mestre (eixos de engenharia, plano XY); flexible: sem vínculo; semi_rigid: sem vínculo no plano; a rigidez vem da membrana das cascas da laje e todos os nós devem pertencer à malha (nós de apoio compartilhados), senão o cálculo é recusado com o nó."},
            "master_node_id":id(),
            "node_ids":{"type":"array","minItems":1,"maxItems":prumo_domain::mechanics::MAX_ITEMS,"items":id()},
            "slab":{"oneOf":[{"type":"null"},object(
                json!({"thickness_m":{"type":"number","exclusiveMinimum":0,"maximum":10},
                    "material_id":id(),
                    "opening_ratio":{"type":"number","minimum":0,"exclusiveMaximum":1}}),
                &["thickness_m","material_id","opening_ratio"])]},
            "mass_centre":{"oneOf":[{"type":"null"},point()]},
            "justification":justification}),
        &[
            "name",
            "kind",
            "master_node_id",
            "node_ids",
            "slab",
            "mass_centre",
            "justification",
        ],
    );
    let equation = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),
            "terms":{"type":"array","minItems":2,"maxItems":64,"items":object(
                json!({"node_id":id(),"dof":dof,"coefficient":{"type":"number"}}),
                &["node_id","dof","coefficient"]),
                "description":"Σ coeficiente·grau = 0 em eixos de engenharia, SI; o primeiro termo é o grau dependente."},
            "justification":justification}),
        &["name", "terms", "justification"],
    );
    let one_way = object(
        json!({"member_id":id(),
            "behavior":{"oneOf":[
                tagged("kind","tension_only",json!({}),&[]),
                tagged("kind","compression_only",json!({}),&[]),
                tagged("kind","cable",json!({"pretension_n":{"type":"number","minimum":0,
                    "maximum":prumo_domain::mechanics::MAX_PRETENSION_N}}),&["pretension_n"])
            ],"description":"Barra só com rigidez axial, num só sentido. A análise linear e a modal a recusam; use second_order em prumo.analysis.run."},
            "justification":justification}),
        &["member_id", "behavior", "justification"],
    );
    let nonlinear = nonlinear_schemas(&justification, &dof);
    json!({"oneOf":[
        tagged("operation","put_constitutive_law",json!({"id":id(),"law":nonlinear[0]}),&["id","law"]),
        tagged("operation","put_fiber_section",json!({"id":id(),"section":nonlinear[1]}),&["id","section"]),
        tagged("operation","put_nonlinear_member",json!({"id":id(),"member":nonlinear[2]}),&["id","member"]),
        tagged("operation","put_nonlinear_spring",json!({"id":id(),"spring":nonlinear[3]}),&["id","spring"]),
        tagged("operation","put_diaphragm",json!({"id":id(),"diaphragm":diaphragm}),&["id","diaphragm"]),
        tagged("operation","put_constraint_equation",json!({"id":id(),"equation":equation}),&["id","equation"]),
        tagged("operation","put_one_way_member",json!({"id":id(),"member":one_way}),&["id","member"]),
        tagged("operation","put_support",json!({"id":id(),"support":support}),&["id","support"]),
        tagged("operation","put_release",json!({"id":id(),"release":release}),&["id","release"]),
        tagged("operation","put_rigid_link",json!({"id":id(),"link":link}),&["id","link"]),
        tagged("operation","put_offset",json!({"id":id(),"offset":offset}),&["id","offset"]),
        tagged("operation","remove",json!({"id":id()}),&["id"])
    ]})
}

/// PRU-027: leis constitutivas, seções de fibras, barras e molas não lineares.
/// Os limites repetem os do domínio e do motor, que os conferem de novo.
fn nonlinear_schemas(justification: &Value, dof: &Value) -> [Value; 4] {
    let positive = json!({"type":"number","exclusiveMinimum":0});
    let non_negative = json!({"type":"number","minimum":0});
    let single = |name: &str, body: Value, required: &[&str]| {
        object(json!({ name: object(body, required) }), &[name])
    };
    let model = json!({"oneOf":[
        single("linear", json!({"modulus_si":positive}), &["modulus_si"]),
        single("bilinear", json!({"modulus_si":positive,"yield_si":positive,
            "hardening_modulus_si":non_negative,
            "rule":{"type":"string","enum":["kinematic","isotropic"]},
            "max_abs_strain_si":{"oneOf":[{"type":"null"},positive]}}),
            &["modulus_si","yield_si","hardening_modulus_si","rule"]),
        single("multilinear", json!({"points":{"type":"array","minItems":2,
            "maxItems":prumo_solver::constitutive::MAX_LAW_POINTS,
            "items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"}},
            "description":"Poligonal [deformação, valor] pela origem, abscissas crescentes; fora dela o estado é declarado fora do domínio."}}),
            &["points"]),
        single("unilateral", json!({"modulus_si":positive,
            "resists":{"type":"string","enum":["tension","compression"]},
            "gap_si":non_negative}), &["modulus_si","resists"]),
        single("concrete", json!({"compressive_strength_pa":positive,"peak_strain":positive,
            "ultimate_strain":positive,"exponent":positive,"tensile_strength_pa":non_negative,
            "softening":{"oneOf":[
                single("linear", json!({"ultimate_strain":positive}), &["ultimate_strain"]),
                single("fracture_energy", json!({"fracture_energy_n_per_m":positive}), &["fracture_energy_n_per_m"])
            ]}}),
            &["compressive_strength_pa","peak_strain","ultimate_strain","exponent","tensile_strength_pa","softening"])
    ],"description":"Parâmetros em SI, todos declarados pelo usuário com a origem; o Prumo não sugere valores normativos."});
    let law = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),
            "quantity":{"type":"string","enum":["stress_strain","force_displacement","moment_rotation"]},
            "model":model,
            "source":text(prumo_domain::nonlinear::MAX_SOURCE_CHARACTERS)}),
        &["name", "quantity", "model", "source"],
    );
    let coordinate = json!({"type":"number","minimum":-1000,"maximum":1000});
    let divisions =
        json!({"type":"integer","minimum":1,"maximum":prumo_solver::fiber::MAX_FIBERS_PER_SECTION});
    let patch = object(
        json!({"law":id(),"y_min_m":coordinate,"y_max_m":coordinate,"z_min_m":coordinate,
            "z_max_m":coordinate,"divisions_y":divisions,"divisions_z":divisions}),
        &[
            "law",
            "y_min_m",
            "y_max_m",
            "z_min_m",
            "z_max_m",
            "divisions_y",
            "divisions_z",
        ],
    );
    let fiber = object(
        json!({"law":id(),"y_m":coordinate,"z_m":coordinate,"area_m2":positive}),
        &["law", "y_m", "z_m", "area_m2"],
    );
    let section = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),
            "patches":{"type":"array","maxItems":prumo_solver::fiber::MAX_FIBERS_PER_SECTION,"items":patch},
            "points":{"type":"array","maxItems":prumo_solver::fiber::MAX_FIBERS_PER_SECTION,"items":fiber}}),
        &["name"],
    );
    let member = object(
        json!({"member_id":id(),"section_id":id(),
            "elements":{"type":"integer","minimum":1,"maximum":prumo_domain::nonlinear::MAX_ELEMENTS_PER_MEMBER},
            "integration_points":{"type":"integer","minimum":1,"maximum":prumo_domain::nonlinear::MAX_INTEGRATION_POINTS},
            "justification":justification}),
        &[
            "member_id",
            "section_id",
            "elements",
            "integration_points",
            "justification",
        ],
    );
    let spring = object(
        json!({"name":text(prumo_domain::MAX_NAME_CHARACTERS),"node_id":id(),"dof":dof,
            "law_id":id(),"justification":justification}),
        &["name", "node_id", "dof", "law_id", "justification"],
    );
    [law, section, member, spring]
}
