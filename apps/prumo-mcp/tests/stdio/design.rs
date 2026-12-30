//! PRU-030 a PRU-035: bases de cálculo por um processo MCP real, com os mesmos
//! comandos e o mesmo serviço da interface. Valores à mão; coeficientes
//! fictícios.
use super::*;
use crate::access_tests::sdk_options;
use crate::analysis_tests::cantilever;
use crate::modal_tests::calculation;
use prumo_app::design::{CombinationOptions, DesignOutcome, DesignRequest, Enumeration};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const L: f64 = 4.0;
const TOLERANCE: f64 = 1.0e-9;

/// Conferência mínima de um valor contra o esquema publicado: tipo, enum,
/// const, campos obrigatórios e desconhecidos, listas e `oneOf`.
fn conforms(value: &Value, schema: &Value) -> bool {
    if let Some(options) = schema["oneOf"].as_array() {
        return options.iter().filter(|s| conforms(value, s)).count() == 1;
    }
    if !schema["const"].is_null() && schema["const"] != *value {
        return false;
    }
    if let Some(names) = schema["enum"].as_array()
        && !names.contains(value)
    {
        return false;
    }
    match schema["type"].as_str() {
        Some("object") => value.as_object().is_some_and(|o| {
            let required = schema["required"].as_array().into_iter().flatten();
            required
                .map(|r| r.as_str().unwrap())
                .all(|r| o.contains_key(r))
                && o.iter().all(|(k, v)| {
                    match (&schema["properties"][k], &schema["additionalProperties"]) {
                        (Value::Null, open) => *open != false,
                        (s, _) => conforms(v, s),
                    }
                })
        }),
        Some("array") => value.as_array().is_some_and(|a| {
            a.len() as u64 >= schema["minItems"].as_u64().unwrap_or(0)
                && a.len() as u64 <= schema["maxItems"].as_u64().unwrap_or(u64::MAX)
                && a.iter().all(|v| conforms(v, &schema["items"]))
        }),
        Some("string") => value.is_string(),
        Some("number") => value.is_number(),
        Some("integer") => value.is_u64() || value.is_i64(),
        Some("boolean") => value.is_boolean(),
        _ => true,
    }
}

fn origin() -> Value {
    json!({"source":"Ensaio","justification":"Valor do teste."})
}
fn c(value: f64) -> Value {
    json!({"value":value,"reference":{"norm":"Norma fictícia","edition":"ensaio","item":"tabela do teste","condition":"só neste teste","informed_by":"teste"}})
}
fn action(name: &str, category: &str, variability: &str, loads: Value) -> Value {
    json!({"name":name,"category":category,"variability":variability,
        "duration":if variability == "permanent" { "permanent" } else { "short" },
        "origin":origin(),"status":{"confirmed":{"responsible":"Eng. Ensaio"}},"loads":loads})
}

#[tokio::test]
async fn design_basis_through_mcp_matches_hand_values_and_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bases.prumo");
    let (host, _, tip) = cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let nodal = project.model.actions.first().map(|a| a.id);
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        let t = tools.iter().find(|t| t.name == tool).unwrap();
        serde_json::to_value(&t.input_schema).unwrap()
    };
    let edits = schema("prumo.model.edit")["properties"]["edit"].clone();
    let edit_schema = edits["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let run_schema = schema("prumo.design.run");
    assert!(!run_schema.to_string().contains("worker"));

    let line = |q: f64| json!([{"member_line":{"member_id":member,"start_m":0.0,"end_m":L,"start_n_per_m":[0,0,q],"end_n_per_m":[0,0,q]}}]);
    let coefficients = |lead: f64, psi: f64, category: &str| json!({"category":category,"leading":[c(lead)],"companion":[c(lead), c(psi)]});
    let wind_id = Uuid::new_v4();
    let seismic_id = Uuid::new_v4();
    let law = Uuid::new_v4();
    let support = prumo_domain::mechanics::state(&project).unwrap().supports[0].id;
    let mut uses = line(-3_000.0);
    if let Some(id) = nodal {
        uses.as_array_mut()
            .unwrap()
            .push(json!({"nodal_action":{"action_id":id}}));
    }
    let permanent = Uuid::new_v4();
    let commands = [
        json!({"operation":"put_action","id":permanent,"action":action("Permanente", "permanent_finish", "permanent", line(-2_000.0))}),
        json!({"operation":"put_action","id":Uuid::new_v4(),"action":action("Uso", "occupancy", "variable", uses)}),
        json!({"operation":"put_rule","id":Uuid::new_v4(),"rule":{"name":"última","kind":"ultimate_normal","permanent_grouping":"together",
            "permanent":[{"category":"permanent_finish","unfavourable":c(1.3),"favourable":c(1.0)}],
            "variable":[coefficients(1.5, 0.7, "occupancy"), coefficients(1.6, 0.5, "wind")]}}),
        json!({"operation":"put_law","id":law,"law":{"id":"lei","modulus":[[0.0, 200.0e9]],"origin":origin(),
            "creep":{"reference_modulus_pa":200.0e9,"final_coefficient":1.0,"age_factor":[[0.0, 1.0]],"development":{"hyperbolic":{"half_time_days":300.0,"exponent":0.4}}}}}),
        json!({"operation":"put_stage_plan","id":Uuid::new_v4(),"plan":{"name":"Execução","justification":"Teste.","end_time_days":100.0,"step_grading":2.0,
            "stages":[{"name":"Única","time_days":0.0,"activate_members":[{"member_id":member,"age_days":28.0,"law_id":law}],"activate_supports":[support],
                "actions":[{"action_id":permanent,"factor":1.0}],"steps_after":8}]}}),
        json!({"operation":"put_wind","id":wind_id,"wind":{"name":"Vento","basic_speed":c(30.0),"air_density_kg_per_m3":c(1.2),"factors":[],
            "profile":{"power":{"coefficient":1.0,"exponent":0.0,"reference_height_m":10.0,"minimum_height_m":1.0,"maximum_height_m":100.0}},"profile_origin":origin(),"ground_z_m":-1.0,
            "directions":[{"id":"y","azimuth_deg":90.0}],
            "zones":[{"id":"placa","polygon_m":[[0,0,0],[L,0,0],[L,0,0.5],[0,0,0.5]],"height_rule":{"reference":{"height_m":10.0}},
                "external":[{"direction":"y","pressure":{"measured":{"value":0.5,"unit":"k_pa","origin":origin()}}}],"internal_applies":false,"target":{"member":{"member_id":member}}}],
            "internal":[{"id":"nula","permeability":"não se aplica","coefficients":[{"direction":"y","coefficient":c(0.0)}]}],
            "static_domain":{"minimum_frequency_hz":c(1.0),"technical_review":{"responsible":"Eng. Ensaio","justification":"Peça rígida."}}}}),
        json!({"operation":"put_seismic","id":seismic_id,"seismic":{"name":"Sismo","site_acceleration":c(0.5),"site_class":"fictícia","site_class_origin":origin(),
            "spectrum":{"ground":c(0.5),"plateau":c(1.25),"plateau_start_s":c(0.1),"plateau_end_s":c(0.5)},"importance":c(1.0),
            "system":{"name":"balanço","response_modification":c(1.0),"overstrength":c(1.0),"displacement_amplification":c(1.0),"ductility_requirements":[]},
            "categories":[{"name":"A","up_to":c(1.0),"methods":[]}],"storeys":[{"name":"P1","node_id":tip,"height_m":4.0,"mass_kg":100.0,"plan_m":[1.0, 1.0]}],"mass_origin":origin(),
            "static_method":{"period_coefficient":c(0.05),"period_exponent":c(0.9),"period_limit":c(1.5),"minimum_coefficient":c(0.0),"distribution_exponent":[[c(0.5), c(1.0)]]},
            "accidental_eccentricity":c(0.05),"minimum_spectral_ratio":c(0.85),"drift_limit":c(0.02),
            "regularity":{"soft_storey_ratio":c(0.7),"mass_ratio":c(1.5),"torsion_ratio":c(1.2)}}}),
        json!({"operation":"set_scope","scope":{"required":["occupancy"]}}),
    ];
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        let revision = host.read().unwrap().revision;
        let answer = call(
            &client,
            "prumo.model.edit",
            json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}}),
        )
        .await;
        assert!(answer.is_object(), "{answer}");
    }
    assert!(!conforms(
        &json!({"operation":"remove","id":law,"path":"/tmp"}),
        &edit_schema
    ));

    let inspected = call(&client, "prumo.design.inspect", json!({})).await;
    assert_eq!(inspected["issues"], json!([]), "{}", inspected["issues"]);
    assert_eq!(
        inspected["basis"]["rules"][0]["spec"]["permanent"][0]["unfavourable"]["reference"]["item"],
        "tabela do teste"
    );
    // 500 Pa × 2 m² para −y (contra a face de normal −y a força é +y).
    let wind = call(&client, "prumo.design.wind", json!({"wind_id":wind_id})).await;
    let force = wind["cases"][0]["resultant"]["force_n"][1]
        .as_f64()
        .unwrap();
    assert!((force.abs() - 1_000.0).abs() < 1e-6, "{force}");

    let revision = host.read().unwrap().revision;
    let request =
        json!({"expected_revision":revision,"request":{"combinations":{"enumeration":"full"}}});
    assert!(conforms(&request, &run_schema));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let rule = &report["outcome"]["combinations"]["rules"][0];
    // Engaste: (1,3·2000 + 1,5·3000)·L²/2 mais a ação nodal, se houver.
    let tip_force = nodal.map_or(0.0, |id| {
        let a = project.model.actions.iter().find(|a| a.id == id).unwrap();
        prumo_domain::model::force_and_couple_in_engineering(&project, a)
            .unwrap()
            .0[2]
    });
    let expected = (1.3 * 2_000.0 + 1.5 * 3_000.0) * L * L / 2.0 - 1.5 * tip_force * L;
    let envelope = &rule["members"][0];
    let extreme = envelope["maximum"][4]["value"]
        .as_f64()
        .unwrap()
        .abs()
        .max(envelope["minimum"][4]["value"].as_f64().unwrap().abs());
    assert!(
        (extreme - expected).abs() < TOLERANCE * expected,
        "{extreme} {expected}"
    );

    // O serviço da interface dá o mesmo resultado, byte a byte.
    let ui = calculation(&path)
        .run_design(
            host.read().unwrap().revision,
            DesignRequest::Combinations(CombinationOptions {
                base: Default::default(),
                rule_ids: vec![],
                enumeration: Enumeration::Full,
            }),
            &AtomicBool::new(false),
        )
        .unwrap();
    let Some(DesignOutcome::Combinations(ours)) = &ui.outcome else {
        panic!("{:?}", ui.issues)
    };
    assert_eq!(
        serde_json::to_value(&ours.rules).unwrap(),
        report["outcome"]["combinations"]["rules"]
    );

    let last = call(&client, "prumo.design.last", json!({"kind":"combinations"})).await;
    assert_eq!(last["current"], true);
    // Remover uma ação usada por uma etapa é recusado; mudar a regra
    // invalida o resultado.
    let rule_id = inspected["basis"]["rules"][0]["id"].clone();
    let revision = host.read().unwrap().revision;
    let answer = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":{"operation":"remove","id":rule_id}}}),
    )
    .await;
    assert!(answer.is_object());
    let last = call(&client, "prumo.design.last", json!({"kind":"combinations"})).await;
    assert_eq!(last["current"], false);
    let refused = call(
        &client,
        "prumo.design.run",
        json!({"expected_revision":host.read().unwrap().revision,"request":{"combinations":{}}}),
    )
    .await;
    assert_eq!(refused["status"], "refused");
    assert_eq!(refused["issues"][0]["code"], "combination_rule_missing");
    assert!(refused["outcome"].is_null());
    client.cancel().await.unwrap();
}
