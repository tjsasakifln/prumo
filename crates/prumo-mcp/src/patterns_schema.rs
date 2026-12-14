//! Public metadata for `edit_patterns` (PRU-019). Validation remains in the domain.
use serde_json::{Value, json};

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":properties,"required":required})
}
fn operation(name: &str, mut properties: Value, required: &[&str]) -> Value {
    properties["operation"] = json!({"type":"string","const":name});
    let mut fields = vec!["operation"];
    fields.extend_from_slice(required);
    object(properties, &fields)
}
fn id() -> Value {
    json!({"type":"string","format":"uuid"})
}
fn nullable_id() -> Value {
    json!({"oneOf":[{"type":"null"},id()]})
}
fn text(max: usize) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max})
}
fn length() -> Value {
    json!({"type":"string","minLength":1,"maxLength":64,
        "description":"Medida com unidade explícita, por exemplo \"5 m\", \"450 cm\" ou \"4,5 m\"."})
}
fn point() -> Value {
    let vector = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}});
    object(
        json!({"values":vector,"unit":{"type":"string","enum":["metre","centimetre","millimetre"]}}),
        &["values", "unit"],
    )
}

pub(super) fn patterns_edit() -> Value {
    let ids = json!({"type":"array","minItems":1,"maxItems":5000,"uniqueItems":true,"items":id()});
    let copy_ids = json!({"type":"array","maxItems":5000,"uniqueItems":true,"items":id(),
        "description":"Peças a copiar. Vazio só ao acrescentar instância a um conjunto existente, que reutiliza a base registrada."});
    let common = |mut extra: Value| {
        extra["group_id"] = id();
        extra["instance_id"] = id();
        extra["name"] = text(128);
        extra["linked"] = json!({"type":"boolean","description":"Vínculo paramétrico: a cópia pode ser atualizada pela base, salvo exceção."});
        extra
    };
    let starter = object(
        json!({
            "name":text(128),
            "kind":{"type":"string","enum":["house","building","warehouse"]},
            "bays_x":{"type":"integer","minimum":1,"maximum":12},
            "bays_y":{"type":"integer","minimum":1,"maximum":12},
            "span_x":length(),"span_y":length(),"storey_height":length(),
            "storeys":{"type":"integer","minimum":1,"maximum":40,"description":"Usado apenas em edifício; casa e galpão têm um pavimento."},
            "material_id":id(),"column_section_id":id(),"beam_section_id":id(),
            "slab_thickness":length(),
            "roof_rise":{"type":"string","maxLength":64,"description":"Somente galpão: altura da cumeeira acima do beiral."}
        }),
        &[
            "name",
            "kind",
            "bays_x",
            "bays_y",
            "span_x",
            "span_y",
            "storey_height",
            "storeys",
            "material_id",
            "column_section_id",
            "beam_section_id",
            "slab_thickness",
            "roof_rise",
        ],
    );
    json!({"oneOf":[
        operation("copy_set", common(json!({"object_ids":copy_ids,"translation":point()})),
            &["group_id","instance_id","name","object_ids","translation","linked"]),
        operation("copy_level", common(json!({"from_level_id":id(),"to_level_id":id(),
            "stack_on_source":{"type":"boolean","description":"Liga explicitamente a base das peças copiadas ao nó coincidente do pavimento de origem; cada ligação fica nas notas da instância."}})),
            &["group_id","instance_id","name","from_level_id","to_level_id","linked","stack_on_source"]),
        operation("propagate", json!({"group_id":id()}), &["group_id"]),
        operation("set_exception", json!({"instance_id":id(),"copy_id":id(),"exception":{"type":"boolean"}}),
            &["instance_id","copy_id","exception"]),
        operation("batch_assign", json!({"object_ids":ids,"material_id":nullable_id(),"section_id":nullable_id(),
            "level_map":{"oneOf":[{"type":"null"},{"type":"array","minItems":2,"maxItems":2,"items":id(),
                "description":"[nível de origem, nível de destino]."}]}}),
            &["object_ids","material_id","section_id","level_map"]),
        operation("create_starter", json!({"id":id(),"input":starter}), &["id","input"])
    ]})
}
