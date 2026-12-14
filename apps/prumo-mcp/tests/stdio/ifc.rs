//! PRU-018 through a real MCP child process: the IFC text travels in the
//! argument (never a path), and the reports match the service used by the UI.
//! The file is Prumo's own fixture, not a file from a real generator.
use super::*;
use prumo_domain::ifc_import::parse_source;
use uuid::Uuid;

const A: &str =
    include_str!("../../../../crates/prumo-domain/fixtures/ifc/fixture-a-ifc2x3-mm.ifc");

fn guid(name: &str) -> String {
    let file = parse_source(A).unwrap();
    file.elements
        .iter()
        .find(|e| e.name.as_deref() == Some(name))
        .unwrap()
        .guid
        .as_str()
        .to_owned()
}

async fn refused(
    client: &RunningService<RoleClient, SdkClient>,
    name: &str,
    args: Value,
) -> String {
    let result = client
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    serde_json::to_string(&result).unwrap()
}

#[tokio::test]
async fn mcp_imports_text_diffs_inspects_and_promotes_like_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ifc.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("IFC MCP", LengthUnit::Metre).unwrap();
    let client = sdk(&path, true).await;
    let mut revision = project.revision;

    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{
        "edit":"add_material","material":{"name":"Concreto C30","family":"concrete",
        "elastic_modulus":{"value":30,"unit":"gigapascal"},
        "density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}}),
    )
    .await;
    revision = result["project"]["revision"].as_u64().unwrap();
    let material = host.read().unwrap().model.materials[0].id;

    // First diff: everything new, losses listed, nothing written.
    let diff = call(&client, "prumo.ifc.diff", json!({"content":A})).await;
    assert_eq!(diff["schema"], "ifc2x3");
    assert!(!diff["new"].as_array().unwrap().is_empty());
    assert_eq!(diff["unchanged"], 0);
    assert!(
        diff["losses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["entity"] == "IFCCOLOURRGB"),
        "{diff}"
    );
    assert_eq!(diff["elements_with_missing_data"], 5);
    assert_eq!(host.read().unwrap().revision, revision, "diff não grava");

    // A path is only text: it is refused by the STEP reader, nothing is read.
    let message = refused(&client, "prumo.ifc.diff", json!({"content":"/etc/passwd"})).await;
    assert!(message.contains("Importação IFC recusada"), "{message}");

    // Import through the same model edit used by the interface.
    let source = Uuid::new_v4();
    let result = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{
        "edit":"edit_ifc","command":{"operation":"import","source_id":source,"name":"Fixture A","content":A}}})).await;
    revision = result["project"]["revision"].as_u64().unwrap();

    // Malformed reimport is refused without changing the revision.
    let truncated = &A[..A.len() / 2];
    let message = refused(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{
        "edit":"edit_ifc","command":{"operation":"reimport","source_id":source,"content":truncated}}})).await;
    assert!(message.contains("Importação IFC recusada"), "{message}");
    assert_eq!(host.read().unwrap().revision, revision, "recusa sem gravar");

    let inspect = call(
        &client,
        "prumo.ifc.inspect",
        json!({"source_id":source,"limit":500}),
    )
    .await;
    let summary = &inspect["sources"][0];
    assert_eq!(summary["analytical_status"], "reference_not_validated");
    assert_eq!(summary["length_unit"]["metres_per_unit"], 0.001);
    assert!(summary["unrecognized"].as_u64().unwrap() >= 1);
    assert_eq!(
        inspect["element_total"].as_u64().unwrap() as usize,
        inspect["elements"].as_array().unwrap().len()
    );
    let same = call(
        &client,
        "prumo.ifc.diff",
        json!({"source_id":source,"content":A}),
    )
    .await;
    assert_eq!(same["same_content"], true);
    assert!(
        same["new"].as_array().unwrap().is_empty()
            && same["changed"].as_array().unwrap().is_empty()
    );

    // Preview, then apply the same promotion.
    let section = Uuid::new_v4();
    let items = json!([{"guid":guid("P1"),"target":{"kind":"member","member_kind":null,"material_id":material,
        "section":{"kind":"from_profile","entry_id":section,"name":"Pilar 20x40 (IFC)"}}}]);
    let preview = call(
        &client,
        "prumo.ifc.promote_preview",
        json!({"source_id":source,"items":items}),
    )
    .await;
    assert_eq!(preview["created_members"], 1);
    assert_eq!(preview["created_catalogue_entries"][0], json!(section));
    assert_eq!(host.read().unwrap().revision, revision, "prévia não grava");
    let result = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{
        "edit":"edit_ifc","command":{"operation":"promote","source_id":source,"items":items,"connection":null}}})).await;
    revision = result["project"]["revision"].as_u64().unwrap();
    let project = host.read().unwrap();
    let object = preview["created_objects"][0]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let identity = &project.model.identities[&object];
    assert_eq!(identity.ifc_guid.as_ref().unwrap().as_str(), guid("P1"));

    // A second promotion of the same GUID is refused and does not write.
    let message = refused(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{
        "edit":"edit_ifc","command":{"operation":"promote","source_id":source,"items":items,"connection":null}}})).await;
    assert!(message.contains("já foi promovido"), "{message}");
    assert_eq!(host.read().unwrap().revision, revision);

    // The UI reads the same service and receives the same report.
    let mcp = call(
        &client,
        "prumo.ifc.inspect",
        json!({"source_id":source,"guid":guid("P1")}),
    )
    .await;
    let ui = host
        .ifc_inspect(
            Some(source),
            Some(&prumo_domain::identity::IfcGuid::try_from(guid("P1")).unwrap()),
            0,
            100,
        )
        .unwrap();
    assert_eq!(ui, mcp);
    assert_eq!(
        mcp["sources"][0]["promotions"][0]["record"]["object_id"],
        json!(object)
    );
    client.cancel().await.unwrap();
}
