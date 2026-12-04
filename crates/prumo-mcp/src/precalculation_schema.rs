//! MCP shape for precalculation commands. Domain validation remains authoritative.
use serde_json::{Value, json};

fn record(fields: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":fields,"required":required})
}
fn edit(kind: &str, mut fields: Value, required: &[&str]) -> Value {
    fields["operation"] = json!({"type":"string","const":kind});
    let mut all = vec!["operation"];
    all.extend(required);
    record(fields, &all)
}
pub(super) fn edit_schema() -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let ids = json!({"type":"array","minItems":1,"maxItems":500,"uniqueItems":true,"items":id});
    let number = json!({"type":"number"});
    let vector = json!({"type":"array","minItems":3,"maxItems":3,"items":number});
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let name = json!({"type":"string","minLength":1,"maxLength":160});
    let optional_id = json!({"oneOf":[id,{"type":"null"}]});
    let freedom = json!({"oneOf":[
        edit("free",json!({}),&[]),
        edit("fixed",json!({}),&[]),
        edit("spring",json!({"stiffness_si":number}),&["stiffness_si"]),
        edit("compression_only",json!({"stiffness_si":number}),&["stiffness_si"])
    ]});
    // Freedom is tagged "kind"; replace only the tag name for this nested family.
    let freedom = {
        let mut f = freedom;
        for item in f["oneOf"].as_array_mut().expect("objects") {
            let value = item["properties"]["operation"]["const"].take();
            item["properties"]
                .as_object_mut()
                .expect("properties")
                .remove("operation");
            item["properties"]["kind"] = json!({"type":"string","const":value});
            for requirement in item["required"].as_array_mut().expect("required") {
                if requirement.as_str() == Some("operation") {
                    *requirement = json!("kind");
                }
            }
        }
        f
    };
    let degrees = json!({"type":"array","minItems":6,"maxItems":6,"items":freedom});
    let rotation = json!({"type":"array","minItems":3,"maxItems":3,"items":vector});
    let support = record(
        json!({"id":id,"node_id":id,"rotation_to_engineering":rotation,
        "freedoms":degrees,"justification":name}),
        &[
            "id",
            "node_id",
            "rotation_to_engineering",
            "freedoms",
            "justification",
        ],
    );
    let release = record(
        json!({"id":id,"member_id":id,"end":{"type":"string","enum":["start","end"]},
        "freedoms":degrees,"justification":name}),
        &["id", "member_id", "end", "freedoms", "justification"],
    );
    let rigid_link = record(
        json!({"id":id,"independent_node_id":id,"dependent_node_id":id,"justification":name}),
        &[
            "id",
            "independent_node_id",
            "dependent_node_id",
            "justification",
        ],
    );
    let sample = record(
        json!({"measured_a":number,"actual_a_m":number,
        "measured_b":number,"actual_b_m":number}),
        &["measured_a", "actual_a_m", "measured_b", "actual_b_m"],
    );
    let trace = record(
        json!({"id":id,"layer":name,"a":vector,"b":vector,"visible":{"type":"boolean"}}),
        &["id", "layer", "a", "b", "visible"],
    );
    let drawing = record(
        json!({"id":id,"label":name,
        "format":{"type":"string","enum":["dxf","pdf_vector","pdf_raster","image"]},
        "sha256":hash,"calibration":sample,"origin_m":vector,
        "traces":{"type":"array","maxItems":2000,"items":trace}}),
        &[
            "id",
            "label",
            "format",
            "sha256",
            "calibration",
            "origin_m",
            "traces",
        ],
    );
    let candidate = record(
        json!({"guid":name,"name":name,"entity_type":name,
        "start_m":vector,"end_m":vector}),
        &["guid", "name", "entity_type", "start_m", "end_m"],
    );
    let ifc = record(
        json!({"id":id,"label":name,"sha256":hash,
        "schema":{"type":"string","enum":["ifc2x3","ifc4","ifc4x3"]},
        "candidates":{"type":"array","maxItems":2000,"items":candidate},
        "unknown_entity_count":{"type":"integer","minimum":0,"maximum":100000}}),
        &[
            "id",
            "label",
            "sha256",
            "schema",
            "candidates",
            "unknown_entity_count",
        ],
    );
    let point = record(
        json!({"values":vector,"unit":{"type":"string","enum":["metre","centimetre","millimetre"]}}),
        &["values", "unit"],
    );
    let optional_sha = json!({"oneOf":[hash,{"type":"null"}]});
    let length = json!({"type":"string","minLength":1,"maxLength":256,
        "description":"Medida com unidade explícita: m, cm ou mm."});
    let lengths = json!({"type":"array","minItems":1,"maxItems":30,"items":length});
    let starter = record(
        json!({"kind":{"type":"string","enum":["house","building","shed"]},"name":name,
        "material_id":id,"column_section_id":id,"beam_section_id":id,
        "bays_x":lengths,"bays_y":lengths,"storey_heights":lengths,
        "slab_thickness":length,"ridge_rise":length}),
        &[
            "kind",
            "name",
            "material_id",
            "column_section_id",
            "beam_section_id",
            "bays_x",
            "bays_y",
            "storey_heights",
        ],
    );
    json!({"oneOf":[
        edit("put_support",json!({"support":support}),&["support"]),
        edit("remove_support",json!({"id":id}),&["id"]),
        edit("put_release",json!({"release":release}),&["release"]),
        edit("remove_release",json!({"id":id}),&["id"]),
        edit("put_rigid_link",json!({"link":rigid_link}),&["link"]),
        edit("remove_rigid_link",json!({"id":id}),&["id"]),
        edit("put_drawing",json!({"reference":drawing,"expected_sha256":optional_sha}),&["reference"]),
        edit("import_dxf",json!({"id":id,"label":name,"source_text":{"type":"string","minLength":1,"maxLength":65536,"description":"Texto DXF UTF-8 ou ASCII. Todo o pedido JSON, inclusive escapes e envelope, deve caber nos 64 KiB do transporte local."}, "expected_sha256":optional_sha,"calibration":sample,"origin_m":vector}),
            &["id","label","source_text","calibration","origin_m"]),
        edit("import_drawing_file",json!({"id":id,"label":name,
            "format":{"type":"string","enum":["pdf_vector","pdf_raster","image"]},
            "source_base64":{"type":"string","minLength":4,"maxLength":60000,"description":"Arquivo PDF, PNG ou JPEG em base64. Todo o pedido JSON deve caber nos 64 KiB do transporte local; arquivos maiores são importados pela interface."},
            "expected_sha256":optional_sha,"calibration":sample,"origin_m":vector,
            "control_points":{"type":"array","maxItems":64,"items":record(json!({"drawing":{"type":"array","minItems":2,"maxItems":2,"items":number},"known_m":{"type":"array","minItems":2,"maxItems":2,"items":number}}),&["drawing","known_m"])},
            "residual_limit_m":{"oneOf":[{"type":"number","exclusiveMinimum":0},{"type":"null"}]},
            "vectorize":{"oneOf":[record(json!({"threshold":{"type":"integer","minimum":0,"maximum":255},"min_length_px":{"type":"integer","minimum":4}}),&["threshold","min_length_px"]),{"type":"null"}]},
            "page":{"oneOf":[{"type":"integer","minimum":1,"maximum":10000,"description":"Página do PDF, a partir de 1. Páginas com /Rotate são lidas na orientação de exibição."},{"type":"null"}]}}),
            &["id","label","format","source_base64","calibration","origin_m"]),
        edit("promote_drawing_contour",json!({"reference_id":id,
            "trace_ids":{"type":"array","minItems":3,"maxItems":512,"items":id},
            "name":name,"material_id":id,"thickness_m":{"type":"number","exclusiveMinimum":0},
            "confirm_dimensions":{"type":"boolean"}}),
            &["reference_id","trace_ids","name","material_id","thickness_m","confirm_dimensions"]),
        edit("put_ifc",json!({"reference":ifc,"expected_sha256":optional_sha}),&["reference"]),
        edit("import_ifc",json!({"id":id,"label":name,"source_text":{"type":"string","minLength":1,"maxLength":65536,"description":"Conteúdo STEP do arquivo IFC2X3, IFC4 ou IFC4X3. Todo o pedido JSON deve caber nos 64 KiB do transporte local; arquivos maiores são importados pela interface."},"expected_sha256":optional_sha}),
            &["id","label","source_text"]),
        edit("promote_drawing",json!({"reference_id":id,"trace_id":id,"name":name,
            "material_id":optional_id,"confirm_dimensions":{"type":"boolean"}}),
            &["reference_id","trace_id","name","confirm_dimensions"]),
        edit("promote_drawing_member",json!({"reference_id":id,"trace_id":id,"member_id":id,"name":name,
            "shape":{"oneOf":[record(json!({"kind":{"const":"beam"}}),&["kind"]),record(json!({"kind":{"const":"column"},"height_m":{"type":"number","exclusiveMinimum":0.000001}}),&["kind","height_m"])]},
            "material_id":id,"section_id":id,"confirm_dimensions":{"type":"boolean"}}),
            &["reference_id","trace_id","member_id","name","shape","material_id","section_id","confirm_dimensions"]),
        edit("promote_ifc",json!({"reference_id":id,"guid":name,
            "material_id":optional_id,"confirm_hypotheses":{"type":"boolean"}}),
            &["reference_id","guid","confirm_hypotheses"]),
        edit("promote_ifc_member",json!({"reference_id":id,"expected_sha256":hash,"guid":name,
            "object_id":id,"material_id":id,"section_id":id,"confirm_hypotheses":{"type":"boolean"}}),
            &["reference_id","expected_sha256","guid","object_id","material_id","section_id","confirm_hypotheses"]),
        edit("copy_batch",json!({"object_ids":ids,"translation":point,"linked":{"type":"boolean"}}),
            &["object_ids","translation","linked"]),
        edit("refresh_linked_copies",json!({"source_ids":ids}),&["source_ids"]),
        edit("apply_starter_template",json!({"id":id,"input":starter}),&["id","input"]),
        edit("decide_starter_pending",json!({"starter_id":id,"code":name,"justification":name}),
            &["starter_id","code","justification"]),
        edit("copy_level",json!({"source_level_id":id,"target_level_id":id,"object_ids":ids,"linked":{"type":"boolean","description":"Mantém as cópias ligadas aos geradores de origem; refresh_linked_copies as atualiza e preserva as cópias editadas localmente."}}),
            &["source_level_id","target_level_id","object_ids"]),
        edit("set_framing_section_batch",json!({"object_ids":ids,"section_id":id}),&["object_ids","section_id"]),
        edit("set_level_batch",json!({"object_ids":ids,"level_id":id,"offset":{"type":"string","minLength":1,"maxLength":256}}),&["object_ids","level_id","offset"]),
        edit("set_material_batch",json!({"object_ids":ids,"material_id":optional_id}),
            &["object_ids","material_id"])
    ]})
}
