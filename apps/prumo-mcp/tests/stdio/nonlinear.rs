//! PRU-027: hipóteses e análise não linear por um processo MCP real, com o
//! mesmo serviço da interface.
use super::*;
use crate::access_tests::{sdk_options, wire};
use uuid::Uuid;

fn law(fy: f64) -> Value {
    json!({"name":"Aço elastoplástico","quantity":"stress_strain",
        "model":{"bilinear":{"modulus_si":200.0e9,"yield_si":fy,"hardening_modulus_si":0.0,"rule":"kinematic"}},
        "source":"Parâmetros de ensaio declarados no teste (não normativos)."})
}

async fn put(client: &RunningService<RoleClient, SdkClient>, revision: &mut u64, command: Value) {
    let result = call(
        client,
        "prumo.model.edit",
        json!({"expected_revision":*revision,"edit":{"edit":"edit_mechanics","command":command}}),
    )
    .await;
    *revision = result["project"]["revision"].as_u64().unwrap();
}

#[tokio::test]
async fn nonlinear_tools_edit_hypotheses_run_and_report_staleness() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("nonlinear.prumo");
    let (host, _material, tip) = crate::analysis_tests::cantilever(&path);
    let member = host.read().unwrap().model.analytical_members[0].id;

    // Sem escopo de cálculo: ferramentas de análise não anunciadas.
    let mut writer = wire(&path, &["--allow-write"]);
    let tools = writer.request("tools/list", json!({})).await;
    assert!(
        !tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"]
                .as_str()
                .unwrap()
                .starts_with("prumo.analysis.nonlinear"))
    );
    writer.stop().await;

    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|t| t.name == "prumo.analysis.nonlinear_run")
        .unwrap();
    let schema = serde_json::to_string(&run_tool.input_schema).unwrap();
    assert!(!schema.contains("worker") && !schema.contains("\"path\""));
    // N4: o esquema publica o teto da tolerância do estudo de seção.
    let study = &run_tool.input_schema["properties"]["options"]["properties"]["section_studies"]["items"]
        ["properties"]["tolerance"];
    assert_eq!(study["maximum"].as_f64(), Some(1.0e-6), "{study}");
    assert!(
        listed
            .iter()
            .any(|t| t.name == "prumo.analysis.nonlinear_last")
    );

    let mut revision = host.read().unwrap().revision;
    let law_id = Uuid::new_v4();
    put(
        &client,
        &mut revision,
        json!({"operation":"put_constitutive_law","id":law_id,"law":law(250.0e6)}),
    )
    .await;
    let section_id = Uuid::new_v4();
    put(&client, &mut revision, json!({"operation":"put_fiber_section","id":section_id,"section":{"name":"Retângulo por fibras",
        "patches":[{"law":law_id,"y_min_m":-0.1,"y_max_m":0.1,"z_min_m":-0.2,"z_max_m":0.2,
            "divisions_y":20,"divisions_z":20}]}})).await;
    // 0,2 x 0,4: a orientação local depende do eixo y do elemento; a ação
    // pequena (10 kN, regime elástico) torna o teste independente dela.
    put(
        &client,
        &mut revision,
        json!({"operation":"put_nonlinear_member","id":Uuid::new_v4(),"member":{
        "member_id":member,"section_id":section_id,"elements":2,"integration_points":3,
        "justification":"Barra por fibras."}}),
    )
    .await;

    // Lei sem origem: recusada pelo domínio, sem alterar o projeto.
    let mut bad = law(250.0e6);
    bad["source"] = json!(" ");
    let refused = client
        .call_tool(
            CallToolRequestParams::new("prumo.model.edit").with_arguments(
                json!({"expected_revision":revision,"edit":{"edit":"edit_mechanics","command":
                {"operation":"put_constitutive_law","id":Uuid::new_v4(),"law":bad}}})
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await;
    assert!(refused.is_err() || refused.unwrap().is_error == Some(true));
    assert_eq!(host.read().unwrap().revision, revision);

    let options = json!({"paths":[{"id":"p","stages":[{"id":"carga","loads":[{"factor":1.0}],
        "increments":4,"control":{"kind":"load"}}]}]});
    // Campo desconhecido (caminho do worker) rejeitado.
    let foreign = client
        .call_tool(
            CallToolRequestParams::new("prumo.analysis.nonlinear_run").with_arguments(
                json!({"expected_revision":revision,"options":options,"worker":"/bin/sh"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    assert!(foreign.is_err() || foreign.unwrap().is_error == Some(true));
    // Limite conferido no servidor, mesmo que o cliente ignore o esquema.
    let paths: Vec<Value> = (0..=prumo_app::nonlinear::MAX_PATHS)
        .map(|i| json!({"id":format!("p{i}"),"stages":[{"id":"s","loads":[],"increments":1,"control":{"kind":"load"}}]}))
        .collect();
    let many = client
        .call_tool(
            CallToolRequestParams::new("prumo.analysis.nonlinear_run").with_arguments(
                json!({"expected_revision":revision,"options":{"paths":paths}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await;
    assert!(many.is_err() || many.unwrap().is_error == Some(true));
    // N4: tolerância do estudo de seção acima do teto comum, recusada pelo
    // servidor como entrada inválida.
    let loose = client
        .call_tool(
            CallToolRequestParams::new("prumo.analysis.nonlinear_run").with_arguments(
                json!({"expected_revision":revision,"options":{"paths":[],"section_studies":[{
                    "id":"mk","section_id":section_id,"axis":"z","axial_force_n":0.0,
                    "curvatures_per_m":[0.001],"characteristic_length_m":1.0,"tolerance":1.0e-3}]}})
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await;
    assert!(loose.is_err() || loose.unwrap().is_error == Some(true));

    let report = call(
        &client,
        "prumo.analysis.nonlinear_run",
        json!({"expected_revision":revision,"options":options}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["engineering_release"], false);
    // Contrato não linear comum: o relatório físico fica em `physical`.
    assert_eq!(report["result"]["nonlinear"]["formulation"], "first_order");
    let nl = &report["result"]["nonlinear"]["physical"];
    assert_eq!(nl["superposition_valid"], false);
    assert_eq!(nl["laws"][0]["law"]["source"], law(250.0e6)["source"]);
    let case = report["result"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "p/carga")
        .unwrap();
    let uz = case["displacements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["node"] == tip.to_string())
        .unwrap()["translation_m"][2]
        .as_f64()
        .unwrap();
    // Regime elástico: P·L³/3EI com a inércia por camadas b·h³/12·(1 − 1/n²),
    // flexão em torno do eixo de maior ou de menor inércia conforme o eixo local.
    let strong = 0.2 * 0.4_f64.powi(3) / 12.0 * (1.0 - 1.0 / 400.0);
    let weak = 0.4 * 0.2_f64.powi(3) / 12.0 * (1.0 - 1.0 / 400.0);
    let closed = |i: f64| -10.0e3 * 64.0 / (3.0 * 200.0e9 * i);
    assert!(
        [strong, weak]
            .iter()
            .any(|i| (uz - closed(*i)).abs() <= 1.0e-6 * closed(*i).abs()),
        "{uz}"
    );

    // O mesmo serviço chamado diretamente dá a mesma resposta numérica.
    let options_typed: prumo_app::NonlinearAnalysisOptions =
        serde_json::from_value(options.clone()).unwrap();
    let direct = ProjectService::open_scoped(
        &path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "ui",
    )
    .unwrap()
    .run_nonlinear_analysis(
        host.read().unwrap().revision,
        options_typed,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        report["result"]["cases"],
        serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap()
    );

    let last = call(&client, "prumo.analysis.nonlinear_last", json!({})).await;
    assert_eq!(last["current"], true);
    // Mudar a lei torna o resultado obsoleto.
    let revision = host.read().unwrap().revision;
    call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_mechanics",
        "command":{"operation":"put_constitutive_law","id":law_id,"law":law(300.0e6)}}}),
    )
    .await;
    let last = call(&client, "prumo.analysis.nonlinear_last", json!({})).await;
    assert_eq!(last["current"], false);
    client.cancel().await.unwrap();
}
