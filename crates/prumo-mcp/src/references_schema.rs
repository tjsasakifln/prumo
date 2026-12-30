//! Public metadata for `edit_references` and the reference tools (PRU-017).
//! Validation remains in the domain; files travel as base64 text, never paths.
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
fn name() -> Value {
    json!({"type":"string","minLength":1,"maxLength":prumo_domain::MAX_NAME_CHARACTERS})
}
fn p2() -> Value {
    json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"},
        "description":"Coordenadas no sistema do desenho original (unidade do desenho, ponto PDF ou pixel com Y para cima)."})
}
fn length_unit() -> Value {
    json!({"type":"string","enum":["metre","centimetre","millimetre"]})
}
fn length() -> Value {
    object(
        json!({"value":{"type":"number"},"unit":length_unit()}),
        &["value", "unit"],
    )
}
fn point() -> Value {
    let vector = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}});
    object(
        json!({"values":vector,"unit":length_unit()}),
        &["values", "unit"],
    )
}
fn drawing_unit() -> Value {
    json!({"type":"string","enum":["millimetre","centimetre","decimetre","metre","kilometre","inch","foot"]})
}
fn placement() -> Value {
    object(
        json!({"anchor":p2(),"origin":point(),"rotation_degrees":{"type":"number"}}),
        &["anchor", "origin", "rotation_degrees"],
    )
}

pub(super) fn calibration() -> Value {
    let distance = json!({"oneOf":[
        tagged("kind","points",json!({"a":p2(),"b":p2(),"length":length()}),&["a","b","length"]),
        tagged("kind","dimension",json!({"entity":{"type":"integer","minimum":0},"length":length()}),&["entity","length"])
    ]});
    object(
        json!({"mode":{"type":"string","enum":["uniform","affine"]},
            "distances":{"type":"array","minItems":1,"maxItems":2,"items":distance}}),
        &["mode", "distances"],
    )
}

pub(super) fn vectorize_options() -> Value {
    object(
        json!({"threshold":{"type":"integer","minimum":0,"maximum":255},
            "min_length_px":{"type":"integer","minimum":2},
            "max_thickness_px":{"type":"integer","minimum":1}}),
        &["threshold", "min_length_px", "max_thickness_px"],
    )
}

pub(super) fn conversion() -> Value {
    let entity = json!({"type":"integer","minimum":0});
    let item = json!({"oneOf":[
        tagged("kind","column",json!({"name":name(),"entity":entity,"section_id":id(),
            "base_offset":length(),"height":length()}),&["name","entity","section_id","base_offset","height"]),
        tagged("kind","beam",json!({"name":name(),"entities":{"type":"array","minItems":1,"maxItems":2,"items":entity},
            "section_id":id(),"elevation_offset":length()}),&["name","entities","section_id","elevation_offset"]),
        tagged("kind","slab",json!({"name":name(),"entity":entity,"thickness":length(),"elevation_offset":length()}),
            &["name","entity","thickness","elevation_offset"])
    ]});
    object(
        json!({"material_id":id(),"items":{"type":"array","minItems":1,
            "maxItems":prumo_domain::references::MAX_CONVERSION_ITEMS,"items":item},
            "accept_dimensional_differences":{"type":"boolean"}}),
        &["material_id", "items", "accept_dimensional_differences"],
    )
}

pub(super) fn reference_edit() -> Value {
    let import = object(
        json!({"name":name(),"file_name":name(),
            "content_base64":{"type":"string","minLength":4,"maxLength":crate::MAX_REQUEST_BYTES,
                "description":"Conteúdo do arquivo DXF ASCII, PDF, PNG ou JPEG em base64 padrão. Limitado pela mensagem MCP de 64 KiB e pelo domínio a 1 MiB."},
            "unit":{"oneOf":[{"type":"null"},drawing_unit()]},
            "paper_scale_denominator":{"type":["number","null"],"exclusiveMinimum":0},
            "page":{"type":["integer","null"],"minimum":1},
            "placement":{"oneOf":[{"type":"null"},placement()]}}),
        &[
            "name",
            "file_name",
            "content_base64",
            "unit",
            "paper_scale_denominator",
            "page",
            "placement",
        ],
    );
    let check = object(
        json!({"name":name(),"a":p2(),"b":p2(),"length":length()}),
        &["name", "a", "b", "length"],
    );
    let trace = object(
        json!({"a":p2(),"b":p2(),"confidence":{"type":"number","minimum":0,"maximum":1},
            "geometric_difference_px":{"type":"number","minimum":0}}),
        &["a", "b", "confidence", "geometric_difference_px"],
    );
    json!({"oneOf":[
        tagged("operation","import",json!({"id":id(),"reference":import}),&["id","reference"]),
        tagged("operation","set_unit",json!({"reference_id":id(),"unit":drawing_unit()}),&["reference_id","unit"]),
        tagged("operation","set_paper_scale",json!({"reference_id":id(),"denominator":{"type":"number","exclusiveMinimum":0}}),&["reference_id","denominator"]),
        tagged("operation","calibrate",json!({"reference_id":id(),"calibration":calibration()}),&["reference_id","calibration"]),
        tagged("operation","place",json!({"reference_id":id(),"placement":placement()}),&["reference_id","placement"]),
        tagged("operation","move",json!({"reference_id":id(),"translation":point(),"rotation_degrees":{"type":"number"}}),&["reference_id","translation","rotation_degrees"]),
        tagged("operation","set_layer_visibility",json!({"reference_id":id(),"layer":name(),"visible":{"type":"boolean"}}),&["reference_id","layer","visible"]),
        tagged("operation","set_checks",json!({"reference_id":id(),"checks":{"type":"array","maxItems":prumo_domain::references::MAX_CHECKS,"items":check}}),&["reference_id","checks"]),
        tagged("operation","accept_traces",json!({"reference_id":id(),"traces":{"type":"array","minItems":1,"maxItems":prumo_domain::references::MAX_TRACES,"items":trace}}),&["reference_id","traces"]),
        tagged("operation","convert",json!({"id":id(),"reference_id":id(),"conversion":conversion(),
            "preview_sha256":{"type":"string","pattern":"^[0-9a-f]{64}$"}}),&["id","reference_id","conversion","preview_sha256"]),
        tagged("operation","remove",json!({"reference_id":id()}),&["reference_id"])
    ]})
}
