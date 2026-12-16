//! PRU-025: transferência de cargas e livro de balanço por um processo MCP
//! real, com a mesma resposta do serviço usado pela interface.
use super::*;
use crate::access_tests::sdk_options;

const RHO: f64 = 7850.0;
const G: f64 = 9.80665;

#[tokio::test]
async fn mcp_transfers_loads_closes_the_ledger_and_matches_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cargas.prumo");
    let (host, _, tip) = super::analysis_tests::cantilever(&path);
    let project = host.read().unwrap();
    let member = project.model.analytical_members[0].id;
    let action = project.model.actions[0].id;
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|t| t.name == "prumo.analysis.run")
        .unwrap();
    assert!(run_tool.input_schema["properties"].get("loads").is_some());
    assert!(
        listed
            .iter()
            .any(|t| t.name == "prumo.analysis.load_balance")
    );
    // Sem cálculo ainda: nada a mostrar.
    let empty = call(&client, "prumo.analysis.load_balance", json!({})).await;
    assert!(empty.is_null(), "{empty}");
    let loads = json!({
        "self_weight":{},
        "point_loads":[{"id":"equipamento","case_id":"equipamentos","target":{"member":{"member_id":member,"distance_m":2.0}},"force_n":[0.0,0.0,-5000.0]}],
        "trace":["equipamento", action.to_string()]
    });
    let revision = project.revision;
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"loads":loads}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    let ledger = &report["load_balance"];
    assert_eq!(ledger["status"], "closed", "{ledger}");
    assert_eq!(ledger["engineering_release"], false);
    let cases = ledger["cases"].as_array().unwrap();
    let ids: Vec<&str> = cases.iter().map(|c| c["case"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "acoes",
            "peso_proprio",
            "equipamentos",
            "rastreio:equipamento",
            &format!("rastreio:{action}")
        ]
    );
    // Peso próprio à mão: 7850 × g × 0,2 × 0,4 × 4 m.
    let pp = cases[1]["applied_force_n"][2].as_f64().unwrap();
    let expected = RHO * G * 0.2 * 0.4 * 4.0;
    assert!((pp + expected).abs() <= 1e-9 * expected, "{pp}");
    // Equipamento a 2 m do engaste: reação 5 kN e momento 10 kN·m.
    let result = &report["result"]["cases"][2];
    let reaction = &result["reactions"][0];
    assert!((reaction["force_n"][2].as_f64().unwrap() - 5000.0).abs() <= 1e-6);
    assert!((reaction["moment_nm"][1].as_f64().unwrap().abs() - 10_000.0).abs() <= 1e-6);
    // A ação nodal rastreada chega ao engaste pela barra.
    let trace = ledger["traces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["load_id"] == action.to_string())
        .unwrap();
    assert_eq!(trace["closed"], true);
    assert_eq!(trace["supports"].as_array().unwrap().len(), 1);
    assert_ne!(trace["supports"][0], tip.to_string());
    // A consulta devolve o mesmo livro e a atualidade.
    let last = call(&client, "prumo.analysis.load_balance", json!({})).await;
    assert_eq!(last["current"], true);
    assert_eq!(&last["ledger"], ledger);
    // O mesmo serviço, chamado como a interface, dá o mesmo livro.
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
    .run_linear_analysis(
        host.read().unwrap().revision,
        serde_json::from_value(json!({"formulation":"euler_bernoulli","loads":loads})).unwrap(),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&direct.load_balance).unwrap()["cases"],
        ledger["cases"]
    );
    // Carga fora da barra: recusa com código e entidade, nada calculado.
    let revision = host.read().unwrap().revision;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"loads":{"point_loads":[{"id":"fora","case_id":"q","target":{"member":{"member_id":member,"distance_m":9.0}},"force_n":[0.0,0.0,-1.0]}]}}),
    )
    .await;
    assert_eq!(refused["status"], "refused_by_translation");
    assert_eq!(
        refused["translation_issues"][0]["code"],
        "load_outside_member"
    );
    assert_eq!(
        refused["translation_issues"][0]["entity_ids"][0],
        member.to_string()
    );
    // Campo desconhecido é recusado pelo contrato (sem caminhos nem extras).
    let error = client
        .call_tool(
            rmcp::model::CallToolRequestParams::new("prumo.analysis.run".to_owned())
                .with_arguments(
                    json!({"expected_revision":revision,"loads":{"file":"/etc/passwd"}})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
        )
        .await;
    assert!(error.is_err() || error.unwrap().is_error == Some(true));
}
