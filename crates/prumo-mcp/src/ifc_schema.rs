//! Public metadata for `edit_ifc` and the IFC tools (PRU-018). Validation
//! remains in the domain reader; MCP never receives a file path, only the
//! text of the file, bounded by the size of one MCP message.
use serde_json::{Value, json};

/// Largest IFC text accepted through MCP. One MCP message is limited to
/// `MAX_REQUEST_BYTES`; the JSON envelope and escapes need the rest.
pub(super) const MAX_MCP_IFC_CHARACTERS: usize = 56 * 1024;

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
pub(super) fn guid() -> Value {
    json!({"type":"string","minLength":22,"maxLength":22,"pattern":"^[0-3][0-9A-Za-z_$]{21}$",
        "description":"IFC GlobalId (22 caracteres)."})
}
pub(super) fn content() -> Value {
    json!({"type":"string","minLength":1,"maxLength":MAX_MCP_IFC_CHARACTERS,
        "description":"Texto completo do arquivo IFC (STEP ISO 10303-21). Nunca um caminho. Arquivos maiores entram pela interface do aplicativo."})
}
pub(super) fn items() -> Value {
    let section = json!({"oneOf":[
        tagged("kind","existing",json!({"entry_id":id()}),&["entry_id"]),
        tagged("kind","from_profile",json!({"entry_id":id(),
            "name":{"type":"string","minLength":1,"maxLength":prumo_domain::MAX_NAME_CHARACTERS}}),&["entry_id","name"])
    ]});
    let target = json!({"oneOf":[
        tagged("kind","member",json!({
            "member_kind":{"oneOf":[{"type":"null"},{"type":"string","enum":["column","beam","bar","truss_bar"]}]},
            "material_id":id(),"section":section}),&["member_kind","material_id","section"]),
        tagged("kind","surface",json!({"material_id":id(),
            "role":{"type":"string","enum":["visual_only","analytical_source"]}}),&["material_id","role"]),
        tagged("kind","level",json!({}),&[])
    ]});
    json!({"type":"array","minItems":1,"maxItems":2000,
        "items":object(json!({"guid":guid(),"target":target}),&["guid","target"])})
}
pub(super) fn connection() -> Value {
    json!({"oneOf":[{"type":"null"},object(json!({
        "tolerance_m":{"type":"number","exclusiveMinimum":0,"maximum":prumo_domain::ifc_import::MAX_CONNECTION_TOLERANCE_M},
        "justification":{"type":"string","minLength":1,"maxLength":prumo_domain::MAX_NAME_CHARACTERS}
    }),&["tolerance_m","justification"])]})
}

pub(super) fn ifc_edit() -> Value {
    let resolution = object(
        json!({"guid":guid(),"decision":{"type":"string","enum":["keep_local","apply_incoming"]}}),
        &["guid", "decision"],
    );
    json!({"oneOf":[
        tagged("operation","import",json!({"source_id":id(),
            "name":{"type":"string","minLength":1,"maxLength":prumo_domain::MAX_NAME_CHARACTERS},
            "content":content()}),&["source_id","name","content"]),
        tagged("operation","reimport",json!({"source_id":id(),"content":content(),
            "resolutions":{"type":"array","maxItems":20000,"items":resolution}}),&["source_id","content"]),
        tagged("operation","promote",json!({"source_id":id(),"items":items(),"connection":connection()}),
            &["source_id","items","connection"]),
        tagged("operation","retire",json!({"source_id":id()}),&["source_id"])
    ]})
}
