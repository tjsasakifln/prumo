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
    json!({"oneOf":[
        tagged("operation","put_diaphragm",json!({"id":id(),"diaphragm":diaphragm}),&["id","diaphragm"]),
        tagged("operation","put_constraint_equation",json!({"id":id(),"equation":equation}),&["id","equation"]),
        tagged("operation","put_support",json!({"id":id(),"support":support}),&["id","support"]),
        tagged("operation","put_release",json!({"id":id(),"release":release}),&["id","release"]),
        tagged("operation","put_rigid_link",json!({"id":id(),"link":link}),&["id","link"]),
        tagged("operation","put_offset",json!({"id":id(),"offset":offset}),&["id","offset"]),
        tagged("operation","remove",json!({"id":id()}),&["id"])
    ]})
}
