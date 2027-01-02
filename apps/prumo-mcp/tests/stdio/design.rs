//! PRU-030 a PRU-035: bases de cálculo por um processo MCP real, com os mesmos
//! comandos e o mesmo serviço da interface. Valores à mão; coeficientes
//! fictícios.
use super::*;
use crate::access_tests::sdk_options;
use crate::analysis_tests::{cantilever, upright};
use crate::modal_tests::calculation;
use prumo_app::design::{CombinationOptions, DesignOutcome, DesignRequest, Enumeration};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const L: f64 = 4.0;
const TOLERANCE: f64 = 1.0e-9;

/// Conferência mínima de um valor contra o esquema publicado: tipo, enum,
/// const, campos obrigatórios e desconhecidos, listas e `oneOf`.
pub(crate) fn conforms(value: &Value, schema: &Value) -> bool {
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

pub(crate) fn origin() -> Value {
    json!({"source":"Ensaio","justification":"Valor do teste."})
}
pub(crate) fn c(value: f64) -> Value {
    json!({"value":value,"reference":{"norm":"Norma fictícia","edition":"ensaio","item":"tabela do teste","condition":"só neste teste","informed_by":"teste"}})
}
pub(crate) fn action(name: &str, category: &str, variability: &str, loads: Value) -> Value {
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

pub(crate) fn concrete() -> Value {
    json!({"name":"C30","code":{"norm":"Norma fictícia","edition":"ensaio","amendments":"nenhuma","verified_by":"teste"},
        "concrete":{"name":"C30","fck_pa":30.0e6,"fck_origin":origin(),"minimum_fck_pa":c(20.0e6),"maximum_fck_pa":c(50.0e6),"mean_increment_pa":c(8.0e6),"partial_factor":c(1.5),"long_term_factor":c(0.8),
            "age_factor":c(1.0),"age_days":28.0,"peak_strain":c(0.002),"ultimate_strain":c(0.0035),"exponent":c(2.0),"service_modulus_pa":c(25.0e9),"tensile_strength_pa":c(3.0e6)},
        "steel":{"name":"Aço","fyk_pa":500.0e6,"fyk_origin":origin(),"partial_factor":c(1.25),"modulus_pa":c(200.0e9),"ultimate_strain":c(0.01)},
        "durability":{"environment_class":"II fictícia","class_origin":origin(),"design_life_years":50.0,"nominal_cover_m":c(0.02),"minimum_fck_pa":c(25.0e6),"maximum_water_cement":c(0.6),"specified_water_cement":0.5}})
}

/// Um exemplo completo de cada verificação, com todos os campos opcionais.
fn checks(ids: &std::collections::BTreeMap<&str, Uuid>) -> Vec<(&'static str, Value)> {
    let i = |n: &str| ids[n];
    let reference = c(1.0)["reference"].clone();
    let bar = |y: f64, z: f64| json!({"y_m":y,"z_m":z,"diameter_m":0.02});
    let outline = json!([[0.0, 0.0], [0.3, 0.0], [0.3, 0.5], [0.0, 0.5]]);
    let bars = json!([
        bar(0.05, 0.05),
        bar(0.25, 0.05),
        bar(0.25, 0.45),
        bar(0.05, 0.45)
    ]);
    let section = json!({"outline_m":outline,"openings_m":[[[0.12, 0.2], [0.18, 0.2], [0.18, 0.3], [0.12, 0.3]]],"bars":bars});
    let table = json!({"points":[[-50.0, 2.0e6], [2000.0, 2.0e6]],"origin":origin()});
    let length = json!({"length_m":8.0,"hypothesis":"balanço","reference":reference});
    let face = json!({"curve":{"logarithmic":{"initial_c":c(20.0),"amplitude_c":c(300.0),"rate_per_min":c(5.0)}},"convection":c(25.0),"emissivity":c(0.7)});
    let cold = json!({"curve":{"table":{"points":[[0.0, 20.0], [300.0, 20.0]],"origin":origin()}},"convection":c(9.0),"emissivity":c(0.7)});
    vec![
        (
            "stability",
            json!({"rule_id":i("rule"),"base_elevation_m":-3.0,"storeys":[{"name":"P1","node_ids":[i("tip")]}],
            "indicators":[{"name":"a","kind":{"global_moment":{}},"materials":["steel"],"minimum_storeys":c(1.0),"allows_transfer":true,"sway_limit":c(1.1),"maximum":c(1.3),"amplification_factor":c(0.95)},
                {"name":"b","kind":{"storey_ratio":{"frame_factor":c(0.85)}},"materials":["steel"],"minimum_storeys":c(1.0),"allows_transfer":true,"sway_limit":c(1.1),"maximum":c(1.3),"amplification_factor":c(1.0)}],
            "horizontal_action_ids":[i("live")],"stiffness_hypothesis":"bruta","torsion_ratio":c(1.2),"drift":{"rule_id":i("service"),"maximum_ratio":c(0.002)}}),
        ),
        (
            "deflection",
            json!({"member_ids":[i("member")],"support":"start_only","combination_kind":"service_rare","steps":[{"name":"escoras","time_days":28.0,"loads":[{"action_id":i("live"),"factor":c(1.0),"sustained":true}]}],"end_time_days":100.0,
            "cracked":{"concrete_id":i("concrete"),"section":section,"inertia_exponent":c(3.0),"by_section":true},"deferred":{"law_id":i("law"),"casting_day":0.0,"creep_factor":c(1.0),"shrinkage_curvature":c(1.0)},"camber_m":0.0,
            "limits":[{"purpose":"vedação","kind":"incremental","after_step":"escoras","span_ratio":c(500.0),"absolute_m":c(0.01)}]}),
        ),
        (
            "vibration",
            json!({"use_description":"caminhar","excited_node_id":i("tip"),"measured_node_id":i("tip"),"direction":[0.0, 0.0, 1.0],"harmonics":[{"order":1,"amplitude_n":300.0,"origin":origin()}],"frequency_range_hz":[1.0, 2.0],
            "damping_ratio":c(0.02),"maximum_acceleration_m_per_s2":c(0.1),"minimum_frequency_hz":c(4.0),"resonance_separation":c(0.2)}),
        ),
        (
            "fatigue",
            json!({"member_id":i("member"),"position_m":0.0,"point_m":[0.0, 0.1],"detail":{"category":"fictícia","material":"steel","reference_range_pa":c(80.0e6),"reference_cycles":c(2.0e6),"slope":c(3.0),"threshold_pa":c(1.0e5),"load_factor":c(1.0),"resistance_factor":c(1.0),"damage_limit":c(1.0)},
            "history":[{"name":"vazia","actions":[]},{"name":"cheia","actions":[{"action_id":i("live"),"factor":1.0}]}],"repetitions":1.0e5,"history_origin":origin()}),
        ),
        (
            "fire",
            json!({"member_ids":[i("member")],"classification":{"occupancy":"fictícia","building_height_m":3.0,"floor_area_m2":100.0,"origin":origin()},"required_time_min":c(30.0),"axis":"z","thermal_expansion_per_k":c(1.2e-5),
            "slab":{"depth_m":0.2,"initial_c":20.0,"conductivity":{"points":[[-50.0, 1.5], [2000.0, 1.5]],"origin":origin()},"volumetric_heat":table,"negative_face":face,"positive_face":cold},
            "hot_properties":[{"material":"steel","name":"módulo retido","retained":table,"reference":reference}],"rule_id":i("exceptional"),"normal_rule_id":i("rule")}),
        ),
        (
            "support_loss",
            json!({"rule_id":i("exceptional"),"removed_member_ids":[],"removed_support_ids":[i("support")],"method":reference,"maximum_displacement_m":c(0.1)}),
        ),
        (
            "concrete_section",
            json!({"concrete_id":i("concrete"),"section":section,"stirrup_diameter_m":0.006,"demands":[{"combination":"externa","forces":{"n":-5.0e5,"my":6.0e4,"mz":2.0e4},"provenance":origin()}]}),
        ),
        (
            "concrete_beam",
            json!({"concrete_id":i("concrete"),"rule_id":i("rule"),"outline_m":outline,"web_width_m":0.3,"effective_flange_m":c(0.3),
            "stretches":[{"name":"T1","member_id":i("member"),"start_m":0.0,"end_m":L,"bars":bars,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15}}],
            "minimum_steel_ratio":c(0.001),"maximum_steel_ratio":c(0.04),"maximum_neutral_axis":c(0.45),"minimum_span_depth":c(2.0),"redistribution":[{"node_id":i("tip"),"factor":0.9}],"redistribution_limits":{"ductility":[c(0.44), c(1.25)],"minimum_factor":c(0.75)},
            "choice":{"diameters_m":[0.016, 0.02],"maximum_count":6,"clear_spacing_m":c(0.02)},
            "shear":{"strut_factor":c(0.25),"concrete_factor":c(0.6),"tensile_strength_pa":c(1.4e6),"strut_angle_deg":c(45.0),"lever_arm_ratio":c(0.9),"maximum_stirrup_stress_pa":c(400.0e6),"minimum_ratio":c(0.001),"spacing_low":[c(0.6), c(0.3)],"spacing_high":[c(0.3), c(0.2)],"spacing_change":c(0.67)},
            "torsion":{"kind":{"compatibility_neglected":{"justification":"ensaio","maximum_shear_ratio":c(0.7)}},"strut_factor":c(0.5),"interaction_limit":c(1.0),"minimum_wall_ratio":c(1.0),"thin_wall_ratio":c(1.0)},
            "openings":[{"member_id":i("member"),"centre_m":2.0,"width_m":0.1,"height_m":0.1}],"opening_limits":{"height_ratio":c(0.25),"width_ratio":c(0.5),"support_distance_ratio":c(2.0)}}),
        ),
        (
            "concrete_column",
            json!({"concrete_id":i("concrete"),"rule_id":i("rule"),"member_id":i("member"),"stretches":[{"end_fraction":1.0,"section":section}],"stirrup_diameter_m":0.006,"restraint":"fixed_at_start","length_y":length,"length_z":length,
            "limits":{"neglect_slenderness":c(35.0),"maximum_slenderness":c(200.0),"minimum_eccentricity":[c(0.015), c(0.03)],"minimum_steel_ratio":c(0.004),"maximum_steel_ratio":c(0.08)},
            "curvature_method":{"numerator":c(0.005),"offset":c(0.5),"maximum":c(0.005),"shape":c(10.0),"uniform_moment":[c(0.6), c(0.4), c(0.4)],"maximum_slenderness":c(90.0)},"refined":true,"creep":{"coefficient":c(1.0)},"locked_in":{"stage_plan_id":i("plan"),"factor":c(1.0)}}),
        ),
    ]
}

/// PRU-036 a PRU-045: cada verificação obedece ao esquema publicado, é
/// gravada pelo MCP e devolve o que o serviço da interface devolve.
#[tokio::test]
async fn checks_and_results_through_mcp_match_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("verificacoes.prumo");
    let (host, _, tip) = cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let nodal = project
        .model
        .actions
        .iter()
        .map(|a| json!({"nodal_action":{"action_id":a.id}}));
    let support = prumo_domain::mechanics::state(&project).unwrap().supports[0].id;
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        serde_json::to_value(&tools.iter().find(|t| t.name == tool).unwrap().input_schema).unwrap()
    };
    let edit_schema = schema("prumo.model.edit")["properties"]["edit"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let mut ids: std::collections::BTreeMap<&str, Uuid> = [
        "live",
        "rule",
        "service",
        "exceptional",
        "law",
        "plan",
        "concrete",
        "burn",
    ]
    .map(|n| (n, Uuid::new_v4()))
    .into();
    ids.extend([("member", member), ("tip", tip), ("support", support)]);
    let mut loads: Vec<Value> = nodal.collect();
    loads.push(json!({"member_line":{"member_id":member,"start_m":0.0,"end_m":L,"start_n_per_m":[0, 0, -3000.0],"end_n_per_m":[0, 0, -3000.0]}}));
    let rule = |name: &str, kind: &str| {
        let mut r = json!({"name":name,"kind":kind,"permanent_grouping":"together","permanent":[],"variable":[{"category":"occupancy","leading":[c(1.5)],"companion":[c(1.0)]}]});
        if kind == "ultimate_exceptional" {
            r["exceptional"] = json!([{"category":"exceptional","factor":c(1.0)}]);
        }
        r
    };
    let mut commands = vec![
        json!({"operation":"put_action","id":ids["live"],"action":action("Uso", "occupancy", "variable", json!(loads))}),
        json!({"operation":"put_rule","id":ids["rule"],"rule":rule("última", "ultimate_normal")}),
        json!({"operation":"put_rule","id":ids["service"],"rule":rule("serviço", "service_rare")}),
        json!({"operation":"put_rule","id":ids["exceptional"],"rule":rule("excepcional", "ultimate_exceptional")}),
        json!({"operation":"put_law","id":ids["law"],"law":{"id":"lei","modulus":[[0.0, 25.0e9]],"origin":origin()}}),
        json!({"operation":"put_stage_plan","id":ids["plan"],"plan":{"name":"Única","justification":"Teste.","end_time_days":1.0,"step_grading":1.0,"stages":[{"name":"Única","time_days":0.0,"activate_members":[{"member_id":member,"age_days":28.0}],"activate_supports":[support],"actions":[{"action_id":ids["live"],"factor":1.0}],"steps_after":1}]}}),
        json!({"operation":"put_concrete","id":ids["concrete"],"concrete":concrete()}),
    ];
    let mut fire = Uuid::nil();
    for (kind, value) in checks(&ids) {
        let id = Uuid::new_v4();
        if kind == "fire" {
            fire = id;
        }
        commands.push(
            json!({"operation":"put_check","id":id,"check":{"name":kind,"kind":{kind:value}}}),
        );
    }
    commands.push(json!({"operation":"put_action","id":ids["burn"],"action":action("Fogo", "exceptional", "exceptional", json!([{"fire":{"check_id":fire}}]))}));
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        // Campo desconhecido é recusado pelo esquema e pelo serviço.
        if command["operation"] == "put_check" {
            let mut extra = command.clone();
            let kind = extra["check"]["name"].as_str().unwrap().to_owned();
            extra["check"]["kind"][&kind]["path"] = json!("/tmp");
            assert!(!conforms(&extra, &edit_schema), "{kind}");
        }
        let revision = host.read().unwrap().revision;
        let answer = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}})).await;
        assert!(answer.is_object(), "{answer}");
    }
    let revision = host.read().unwrap().revision;
    let request = json!({"expected_revision":revision,"request":{"checks":{}}});
    assert!(conforms(&request, &schema("prumo.design.run")));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let own = report["outcome"]["checks"]["checks"].as_array().unwrap();
    assert_eq!(own.len(), 9);
    // Nenhuma verificação some: cada uma tem estado e ao menos uma linha.
    assert!(
        own.iter()
            .all(|c| c["state"].is_string() && !c["verifications"].as_array().unwrap().is_empty())
    );
    let state = |name: &str| own.iter().find(|c| c["name"] == name).unwrap()["state"].clone();
    assert_eq!(state("vibration"), "incomplete_data");
    assert_eq!(state("fire"), "not_calculated");
    let request = json!({"expected_revision":host.read().unwrap().revision,"request":{"combinations":{"rule_ids":[ids["rule"]]}}});
    call(&client, "prumo.design.run", request).await;
    // A interface usa o mesmo serviço: mesmos resultados, byte a byte.
    let ui = calculation(&path);
    let ours = ui
        .run_design(
            host.read().unwrap().revision,
            DesignRequest::Checks(Box::default()),
            &AtomicBool::new(false),
        )
        .unwrap();
    fn differences(path: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                    differences(&format!("{path}/{k}"), &a[k], &b[k], out);
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (i, (p, q)) in x.iter().zip(y).enumerate() {
                    differences(&format!("{path}/{i}"), p, q, out);
                }
            }
            _ if a != b => out.push(format!("{path}: {a} != {b}")),
            _ => {}
        }
    }
    let mut out = Vec::new();
    differences(
        "",
        &serde_json::to_value(&ours.outcome).unwrap(),
        &report["outcome"],
        &mut out,
    );
    assert!(out.is_empty(), "{out:#?}");

    ui.run_design(
        host.read().unwrap().revision,
        DesignRequest::Combinations(CombinationOptions {
            base: Default::default(),
            rule_ids: vec![ids["rule"]],
            enumeration: Enumeration::Full,
        }),
        &AtomicBool::new(false),
    )
    .unwrap();
    let query = json!({"source":{"combination":{"rule_id":ids["rule"]}},"component":"my","extreme":"maximum","member_ids":[member],"material":"steel","cut":{"member_id":member,"x_m":1.0},"deformation_scale":50.0,"check_state":"satisfies"});
    let explore_schema = schema("prumo.results.explore");
    assert!(
        conforms(&query, &explore_schema)
            && !conforms(
                &json!({"source":{"combination":{}},"component":"my","path":"/tmp"}),
                &explore_schema
            )
    );
    let mut theirs = call(&client, "prumo.results.explore", query.clone()).await;
    let mut view = serde_json::to_value(
        ui.explore_results(&serde_json::from_value(query).unwrap())
            .unwrap(),
    )
    .unwrap();
    // Entre duas execuções mudam a revisão, que entra no rótulo e no SHA-256
    // do resultado, e a identidade do registro.
    let sha = [&theirs, &view].map(|v| v["evidence"]["result_sha256"].clone());
    for v in [&mut theirs, &mut view] {
        for e in ["/evidence", "/checks/evidence"] {
            let e = v.pointer_mut(e).unwrap();
            assert_eq!(e["current"], true, "{e}");
            (e["record_id"], e["calculated_revision"]) = (Value::Null, Value::Null);
        }
        v["project_revision"] = Value::Null;
        for x in v["explanations"].as_array_mut().unwrap() {
            assert!(sha.contains(&x["result_sha256"]) || x["text"].as_str().unwrap().contains("("));
            for field in ["record_id", "revision", "result_sha256"] {
                x[field] = Value::Null;
            }
        }
        v["evidence"]["result_sha256"] = Value::Null;
    }
    let mut out = Vec::new();
    differences("", &theirs, &view, &mut out);
    assert!(out.is_empty(), "{out:#?}");
    assert_eq!(theirs["emission"]["allowed"], false);
    client.cancel().await.unwrap();
}

/// PRU-051: detalhamento de viga pelo MCP, com o mesmo resultado da
/// interface. Balanço de 4 m engastado, 10 kN na ponta e 3 kN/m, fator 1,5;
/// na face do apoio (0,15 m) a força a ancorar é M/z + V/2 com z = 0,9·0,35
/// m, e 2 φ 25 com gancho de 0,3 m pedem 0,7·lb·F/(As·fyd), mais que os
/// 0,15 m disponíveis.
#[tokio::test]
async fn beam_detailing_through_mcp_matches_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("detalhe.prumo");
    let (host, _, _) = cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let root = project.model.analytical_members[0].start_node_id;
    let mut loads: Vec<Value> = project
        .model
        .actions
        .iter()
        .map(|a| json!({"nodal_action":{"action_id":a.id}}))
        .collect();
    loads.push(json!({"member_line":{"member_id":member,"start_m":0.0,"end_m":L,"start_n_per_m":[0, 0, -3000.0],"end_n_per_m":[0, 0, -3000.0]}}));
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        serde_json::to_value(&tools.iter().find(|t| t.name == tool).unwrap().input_schema).unwrap()
    };
    let edit_schema = schema("prumo.model.edit")["properties"]["edit"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let (rule, material) = (Uuid::new_v4(), Uuid::new_v4());
    let commands = [
        json!({"operation":"put_action","id":Uuid::new_v4(),"action":action("Uso", "occupancy", "variable", json!(loads))}),
        json!({"operation":"put_rule","id":rule,"rule":{"name":"última","kind":"ultimate_normal","permanent_grouping":"together","permanent":[],"variable":[{"category":"occupancy","leading":[c(1.5)],"companion":[c(1.0)]}]}}),
        json!({"operation":"put_concrete","id":material,"concrete":concrete()}),
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Detalhe","kind":{"beam_detailing":{"concrete_id":material,"rule_id":rule,
            "spans":[{"member_id":member,"outline_m":[[0.0, 0.0], [0.2, 0.0], [0.2, 0.4], [0.0, 0.4]],"web_width_m":0.2}],
            "lines":[{"name":"S1","position_m":[0.05, 0.35]},{"name":"S2","position_m":[0.15, 0.35]},{"name":"I1","position_m":[0.05, 0.04]},{"name":"I2","position_m":[0.15, 0.04]}],
            "bars":[{"line":"S1","diameter_m":0.025,"start_m":0.0,"end_m":L,"hooks_m":[0.3, 0.0]},{"line":"S2","diameter_m":0.025,"start_m":0.0,"end_m":L,"hooks_m":[0.3, 0.0]},
                {"line":"I1","diameter_m":0.01,"start_m":0.0,"end_m":L},{"line":"I2","diameter_m":0.01,"start_m":0.0,"end_m":L}],
            "stirrups":[{"start_m":0.0,"end_m":L,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15}}],
            "supports":[{"node_id":root,"width_m":0.3}],
            "shear":{"strut_factor":c(0.25),"concrete_factor":c(0.6),"tensile_strength_pa":c(1.4e6),"strut_angle_deg":c(45.0),"lever_arm_ratio":c(0.9),"maximum_stirrup_stress_pa":c(400.0e6),"minimum_ratio":c(0.001),"spacing_low":[c(0.6), c(0.3)],"spacing_high":[c(0.3), c(0.2)],"spacing_change":c(0.67)},
            "bond_strength_pa":c(2.5e6),"hook_factor":c(0.7),"minimum_hook_diameters":c(5.0),"lap_factor":c(1.5),"lap_region_factor":c(1.3),"maximum_lapped_fraction":c(0.5),"clear_spacing_m":c(0.025),
            "maximum_stirrup_spacing_m":c(0.3),"minimum_support_anchorage_m":c(0.1),"steel_density_kg_m3":c(7850.0)}}}}),
    ];
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        if command["operation"] == "put_check" {
            let mut extra = command.clone();
            extra["check"]["kind"]["beam_detailing"]["path"] = json!("/tmp");
            assert!(!conforms(&extra, &edit_schema));
        }
        let revision = host.read().unwrap().revision;
        let answer = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}})).await;
        assert!(answer.is_object(), "{answer}");
    }
    let request =
        json!({"expected_revision":host.read().unwrap().revision,"request":{"checks":{}}});
    assert!(conforms(&request, &schema("prumo.design.run")));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let detailing = &report["outcome"]["checks"]["checks"][0];
    assert_eq!(detailing["state"], "does_not_satisfy", "{detailing}");
    let anchor = detailing["verifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "ancoragem no apoio inicial, face superior")
        .unwrap();
    let face = 0.15;
    let moment = 1.5 * (10.0e3 * (L - face) + 3000.0 * (L - face).powi(2) / 2.0);
    let shear = 1.5 * (10.0e3 + 3000.0 * (L - face));
    let force = moment / (0.9 * 0.35) + shear / 2.0;
    let lb = 0.025 / 4.0 * 400.0e6 / 2.5e6;
    let area = 2.0 * std::f64::consts::PI * 0.025 * 0.025 / 4.0;
    let need = 0.7 * lb * force / (area * 400.0e6);
    assert!(
        (anchor["limit"].as_f64().unwrap() - need).abs() < 1e-6 * need,
        "{anchor}"
    );
    assert!((anchor["demand"].as_f64().unwrap() - face).abs() < 1e-12);
    assert_eq!(anchor["state"], "does_not_satisfy");
    let detail = &detailing["detail"]["beam_detailing"];
    assert_eq!(detail["marks"][0]["cut_length_m"], json!(L + 0.3));
    assert!(detail["drawing_svg"].as_str().unwrap().contains("N1 ø25"));
    // A interface usa o mesmo serviço: mesmo resultado.
    let ui = calculation(&path);
    let ours = ui
        .run_design(
            host.read().unwrap().revision,
            DesignRequest::Checks(Box::default()),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&ours.outcome).unwrap(),
        report["outcome"]
    );
}

/// PRU-052 por MCP: pilar de um trecho engastado na base, nó de 0,9 m no
/// topo, com
/// arranques de 0,7 m e 0,9 m contra lb(20) = 0,8 m; o mesmo resultado sai
/// do serviço da interface.
#[tokio::test]
async fn column_detailing_through_mcp_matches_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("detalhe.prumo");
    let (host, _, _) = upright(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let top = project.model.analytical_members[0].end_node_id;
    let mut loads: Vec<Value> = project
        .model
        .actions
        .iter()
        .map(|a| json!({"nodal_action":{"action_id":a.id}}))
        .collect();
    loads.push(json!({"member_line":{"member_id":member,"start_m":0.0,"end_m":L,"start_n_per_m":[0, 0, -3000.0],"end_n_per_m":[0, 0, -3000.0]}}));
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        serde_json::to_value(&tools.iter().find(|t| t.name == tool).unwrap().input_schema).unwrap()
    };
    let edit_schema = schema("prumo.model.edit")["properties"]["edit"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let (rule, material) = (Uuid::new_v4(), Uuid::new_v4());
    let commands = [
        json!({"operation":"put_action","id":Uuid::new_v4(),"action":action("Uso", "occupancy", "variable", json!(loads))}),
        json!({"operation":"put_rule","id":rule,"rule":{"name":"última","kind":"ultimate_normal","permanent_grouping":"together","permanent":[],"variable":[{"category":"occupancy","leading":[c(1.5)],"companion":[c(1.0)]}]}}),
        json!({"operation":"put_concrete","id":material,"concrete":concrete()}),
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Pilar","kind":{"column_detailing":{"concrete_id":material,"rule_id":rule,
            "segments":[{"member_id":member,"outline_m":[[0.0, 0.0], [0.2, 0.0], [0.2, 0.4], [0.0, 0.4]],"effective_length_m":4.0}],
            "lines":[{"name":"A","position_m":[0.05, 0.05]},{"name":"B","position_m":[0.15, 0.05]},{"name":"C","position_m":[0.15, 0.35]},{"name":"D","position_m":[0.05, 0.35]}],
            "bars":[{"line":"A","diameter_m":0.02,"start_m":-0.7,"end_m":3.95},{"line":"B","diameter_m":0.02,"start_m":-0.7,"end_m":3.95},
                {"line":"C","diameter_m":0.02,"start_m":-0.9,"end_m":3.95},{"line":"D","diameter_m":0.02,"start_m":-0.9,"end_m":3.95}],
            "ties":[{"start_m":0.0,"end_m":L,"diameter_m":0.0063,"spacing_m":0.15,"path_m":[[0.025, 0.025], [0.175, 0.025], [0.175, 0.375], [0.025, 0.375]],"hooks_m":0.1}],
            "joints":[{"node_id":top,"below_m":0.9,"above_m":0.0,"bars":[]}],
            "bond_strength_pa":c(2.5e6),"hook_factor":c(0.7),"minimum_hook_diameters":c(5.0),"lap_factor":c(1.5),"clear_spacing_m":c(0.025),
            "maximum_tie_spacing_m":c(0.2),"tie_spacing_side_factor":c(1.0),"tie_spacing_bar_factor":c(12.0),"minimum_tie_ratio":c(0.25),
            "restrained_distance_m":c(0.15),"minimum_steel_ratio":c(0.004),"maximum_steel_ratio":c(0.08),"neglect_slenderness":c(80.0),
            "minimum_eccentricity_m":c(0.015),"minimum_eccentricity_factor":c(0.03),"steel_density_kg_m3":c(7850.0)}}}}),
    ];
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        if command["operation"] == "put_check" {
            let mut extra = command.clone();
            extra["check"]["kind"]["column_detailing"]["path"] = json!("/tmp");
            assert!(!conforms(&extra, &edit_schema));
        }
        let revision = host.read().unwrap().revision;
        let answer = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}})).await;
        assert!(answer.is_object(), "{answer}");
    }
    let request =
        json!({"expected_revision":host.read().unwrap().revision,"request":{"checks":{}}});
    assert!(conforms(&request, &schema("prumo.design.run")));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let detailing = &report["outcome"]["checks"]["checks"][0];
    // Arranque curto reprova; a primeira ordem sem verificação de
    // estabilidade global fica registrada como dado incompleto.
    assert_eq!(detailing["state"], "does_not_satisfy", "{detailing}");
    let find = |name: &str| {
        detailing["verifications"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap_or_else(|| panic!("{name}: {detailing}"))
            .clone()
    };
    // Arranques: 0,7 m em A contra lb(20) = 0,8 m (reprova); 0,9 m em C.
    let lb = 0.02 / 4.0 * 400.0e6 / 2.5e6;
    let a = find("continuidade A");
    assert!((a["demand"].as_f64().unwrap() - 0.7).abs() < 1e-12, "{a}");
    assert!((a["limit"].as_f64().unwrap() - lb).abs() < 1e-12, "{a}");
    assert_eq!(a["state"], "does_not_satisfy");
    assert_eq!(find("continuidade C")["state"], "satisfies");
    // Taxa mínima: 4φ20 sobre 0,2 x 0,4.
    let rate = find("taxa mínima");
    let steel = 4.0 * std::f64::consts::PI * 0.02 * 0.02 / 4.0;
    assert!(
        (rate["demand"].as_f64().unwrap() - steel / 0.08).abs() < 1e-9,
        "{rate}"
    );
    assert_eq!(find("efeitos globais")["state"], "incomplete_data");
    let detail = &detailing["detail"]["column_detailing"];
    assert_eq!(detail["marks"].as_array().unwrap().len(), 2);
    assert_eq!(detail["ties"][0]["quantity"], json!(27));
    assert!(detail["drawing_svg"].as_str().unwrap().contains("A ø20"));
    // A interface usa o mesmo serviço: mesmo resultado.
    let ui = calculation(&path);
    let ours = ui
        .run_design(
            host.read().unwrap().revision,
            DesignRequest::Checks(Box::default()),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&ours.outcome).unwrap(),
        report["outcome"]
    );
}

/// PRU-053 por MCP: laje 4 x 4 m sobre quatro pilares com barras
/// inferiores φ10 c/10 em x gravadas pelo esquema publicado; 40 barras de
/// 3,96 m (cobrimento de 0,02 m em cada ponta) e o mesmo resultado no
/// serviço da interface.
#[tokio::test]
async fn surface_detailing_through_mcp_matches_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("superficie.prumo");
    let f = crate::slab_tests::floor(&path);
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        serde_json::to_value(&tools.iter().find(|t| t.name == tool).unwrap().input_schema).unwrap()
    };
    let edit_schema = schema("prumo.model.edit")["properties"]["edit"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let (rule, material) = (Uuid::new_v4(), Uuid::new_v4());
    let region = json!([[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]]);
    let commands = [
        json!({"operation":"put_action","id":Uuid::new_v4(),"action":action("Revestimento", "permanent_finish", "permanent",
            json!([{"area":{"surface_id":f.surface,"pressure_pa":5000.0,"direction":[0.0,0.0,-1.0]}}]))}),
        json!({"operation":"put_rule","id":rule,"rule":{"name":"ELU","kind":"ultimate_normal","permanent_grouping":"together",
            "permanent":[{"category":"permanent_finish","unfavourable":c(1.4),"favourable":c(1.0)}],"variable":[]}}),
        json!({"operation":"put_concrete","id":material,"concrete":concrete()}),
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Laje","kind":{"surface_detailing":{"concrete_id":material,"rule_id":rule,
            "surfaces":[{"surface_id":f.surface,"reinforcement_angle_deg":0.0,"outer_direction":"x",
                "strips":[{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0]}]}],
            "bar_sets":[{"name":"Ix","surface":0,"face":"-z","direction":"x","diameter_m":0.01,"spacing_m":0.1,"region_m":region,"role":{"kind":"main"}}],
            "bond_strength_pa":c(2.5e6),"maximum_spacing_m":c(0.2),"minimum_steel_ratio":c(0.0015),"opening_reach_m":c(0.3),
            "steel_density_kg_m3":c(7850.0),"label_height_m":c(0.05),"maximum_neutral_axis":c(0.45),
            "punching_first_row_m":c(0.1)}}}}),
    ];
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        if command["operation"] == "put_check" {
            let mut extra = command.clone();
            extra["check"]["kind"]["surface_detailing"]["bar_sets"][0]["cover_m"] = json!(0.03);
            assert!(!conforms(&extra, &edit_schema));
        }
        let revision = f.host.read().unwrap().revision;
        let answer = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}})).await;
        assert!(answer.is_object(), "{answer}");
    }
    let request =
        json!({"expected_revision":f.host.read().unwrap().revision,"request":{"checks":{}}});
    assert!(conforms(&request, &schema("prumo.design.run")));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let detailing = &report["outcome"]["checks"]["checks"][0];
    let find = |name: &str, element: &str| {
        detailing["verifications"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name && v["element"] == element)
            .unwrap_or_else(|| panic!("{name}: {detailing}"))
            .clone()
    };
    // O corte vai de borda livre a borda livre e a laje só tem a camada
    // -z x: a flexão e x/d são comparadas, mas a faixa de borda e as outras
    // camadas faltam, e o detalhamento não é dado como aprovado.
    assert_eq!(
        find("flexão x face -z", "Laje L1 / meio")["state"],
        "satisfies",
        "{detailing}"
    );
    assert_eq!(
        find("x/d x face -z", "Laje L1 / meio")["state"],
        "satisfies"
    );
    assert_eq!(
        find("faixa de borda x face -z", "Laje L1 / meio")["state"],
        "incomplete_data"
    );
    assert_eq!(
        find("armadura principal", "Laje L1 face +z y")["state"],
        "incomplete_data"
    );
    assert_ne!(detailing["state"], "satisfies", "{detailing}");
    assert_eq!(find("espaçamento", "Ix")["state"], "satisfies");
    let detail = &detailing["detail"]["surface_detailing"];
    assert_eq!(detail["bars"].as_array().unwrap().len(), 40);
    let mass = 40.0 * 3.96 * std::f64::consts::PI * 0.01 * 0.01 / 4.0 * 7850.0;
    assert!(
        (detail["total_mass_kg"].as_f64().unwrap() - mass).abs() < 1e-9 * mass,
        "{detail}"
    );
    assert!(
        detail["drawings"][0]["svg"]
            .as_str()
            .unwrap()
            .contains("N1 Ix φ10 c/10")
    );
    // A interface usa o mesmo serviço: mesmo resultado.
    let ui = calculation(&path);
    let ours = ui
        .run_design(
            f.host.read().unwrap().revision,
            DesignRequest::Checks(Box::default()),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&ours.outcome).unwrap(),
        report["outcome"]
    );
}
