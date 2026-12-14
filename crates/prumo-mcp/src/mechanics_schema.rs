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
    json!({"oneOf":[
        tagged("operation","put_support",json!({"id":id(),"support":support}),&["id","support"]),
        tagged("operation","put_release",json!({"id":id(),"release":release}),&["id","release"]),
        tagged("operation","put_rigid_link",json!({"id":id(),"link":link}),&["id","link"]),
        tagged("operation","put_offset",json!({"id":id(),"offset":offset}),&["id","offset"]),
        tagged("operation","remove",json!({"id":id()}),&["id"])
    ]})
}
