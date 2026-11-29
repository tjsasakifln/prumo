use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::framing::{MemberKind, SectionVariation};
use prumo_domain::identity::{IfcGuid, SourceOrigin};
use prumo_domain::model::{MaterialFamily, MaterialInput, ModelEdit, apply_model_edit};
use prumo_domain::precalculation::{
    IfcCandidate, IfcChangeKind, IfcFieldChanged, IfcReference, IfcSchema, PrecalculationEdit,
    ifc_reference_reviews, state,
};
use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};
use prumo_domain::{ChangeRecord, DomainError, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

fn empty_project() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Projeto de reimportação".into(),
        revision: 1,
        units: LengthUnit::Metre,
        objects: Vec::new(),
        environments: Vec::new(),
        networks: Vec::new(),
        ports: Vec::new(),
        connections: Vec::new(),
        history: vec![ChangeRecord {
            revision: 1,
            actor: "revisor".into(),
            operation: "create".into(),
            timestamp_unix_ms: 0,
        }],
        normative: Default::default(),
        model: Default::default(),
        dependencies: Default::default(),
        extensions: Default::default(),
    }
}

fn stage(project: &mut Project, command: PrecalculationEdit) -> Result<(), DomainError> {
    edit(project, ModelEdit::EditPrecalculation { command })
}

fn edit(project: &mut Project, command: ModelEdit) -> Result<(), DomainError> {
    apply_model_edit(project, command, "revisor")?;
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "revisor".into(),
        operation: "edit".into(),
        timestamp_unix_ms: 0,
    });
    project.validate()
}

fn seed_hypotheses(project: &mut Project) -> (Uuid, Uuid) {
    edit(
        project,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Aço da fixture".into(),
                family: MaterialFamily::Steel,
                elastic_modulus: PressureInput {
                    value: 200.0,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 7850.0,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.3,
            },
        },
    )
    .unwrap();
    let material_id = project.model.materials[0].id;
    let section_id = Uuid::new_v4();
    edit(
        project,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: section_id,
                revision: 1,
                name: "Retângulo 20 x 40 cm de prova".into(),
                source: CatalogSource {
                    publisher: "Prumo teste".into(),
                    reference: "Dimensões originais".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Fixture original".into(),
                    original_record: None,
                },
                applicability: Vec::new(),
                customization: None,
                payload: CatalogPayload::Section {
                    shape: SectionShape::Rectangle {
                        width_m: 0.2,
                        height_m: 0.4,
                    },
                },
            },
        },
    )
    .unwrap();
    (material_id, section_id)
}

fn candidate(index: u128, name: &str, height: f64) -> IfcCandidate {
    IfcCandidate {
        guid: IfcGuid::from_uuid(Uuid::from_u128(index)).as_str().into(),
        name: name.into(),
        entity_type: "IFCCOLUMN".into(),
        start_m: [0.0; 3],
        end_m: [0.0, 0.0, height],
    }
}

fn reference(id: Uuid, sha_digit: char, candidates: Vec<IfcCandidate>) -> IfcReference {
    IfcReference {
        id,
        label: "Referência estrutural".into(),
        sha256: sha_digit.to_string().repeat(64),
        schema: IfcSchema::Ifc4,
        candidates,
        unknown_entity_count: 7,
    }
}

fn put(
    project: &mut Project,
    reference: IfcReference,
    expected: Option<&str>,
) -> Result<(), DomainError> {
    stage(
        project,
        PrecalculationEdit::PutIfc {
            reference,
            expected_sha256: expected.map(str::to_owned),
        },
    )
}

fn promote(project: &mut Project, reference_id: Uuid, guid: &str) -> Result<(), DomainError> {
    stage(
        project,
        PrecalculationEdit::PromoteIfc {
            reference_id,
            guid: guid.into(),
            material_id: None,
            confirm_hypotheses: true,
        },
    )
}

#[test]
fn replacement_compares_guid_changes_and_keeps_original_geometry_and_provenance() {
    let mut project = empty_project();
    let id = Uuid::new_v4();
    let edited = candidate(101, "Pilar a revisar", 3.0);
    let removed = candidate(102, "Pilar removido", 4.0);
    let retained = candidate(103, "Pilar sem mudança", 5.0);
    let added = candidate(104, "Pilar incluído", 4.5);
    let original = reference(
        id,
        'a',
        vec![edited.clone(), removed.clone(), retained.clone()],
    );
    put(&mut project, original.clone(), None).unwrap();
    promote(&mut project, id, &edited.guid).unwrap();
    promote(&mut project, id, &removed.guid).unwrap();
    let edited_id = project.objects[0].id;
    let removed_id = project.objects[1].id;
    let objects = project.objects.clone();
    let identities = project.model.identities.clone();

    let changed = IfcCandidate {
        name: "Pilar revisto".into(),
        end_m: [0.0, 0.0, 3.3],
        ..edited.clone()
    };
    let mut revised = reference(id, 'b', vec![added.clone(), retained, changed]);
    revised.schema = IfcSchema::Ifc4x3;
    revised.unknown_entity_count = 3;
    put(&mut project, revised.clone(), Some(&original.sha256)).unwrap();
    assert_eq!(project.objects, objects);
    assert_eq!(project.model.identities, identities);

    let restored: Project = serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
    restored.validate().unwrap();
    let data = state(&restored).unwrap();
    assert_eq!(data.ifc_history, vec![original.clone()]);
    let reports = ifc_reference_reviews(&restored, &data);
    let report = &reports[0];
    assert_eq!(report.reference_id, id);
    assert_eq!(report.current_sha256, revised.sha256);
    assert_eq!(report.archived_revisions, 1);
    let comparison = report.comparison.as_ref().unwrap();
    assert_eq!(comparison.previous_sha256, original.sha256);
    assert_eq!(comparison.previous_schema, IfcSchema::Ifc4);
    assert_eq!(comparison.previous_unknown_entity_count, 7);
    assert_eq!(
        (
            comparison.added,
            comparison.changed,
            comparison.removed,
            comparison.unchanged
        ),
        (1, 1, 1, 1)
    );
    let find = |guid: &str| comparison.changes.iter().find(|c| c.guid == guid).unwrap();
    assert_eq!(find(&edited.guid).kind, IfcChangeKind::Changed);
    assert_eq!(
        find(&edited.guid).fields_changed,
        [IfcFieldChanged::Geometry, IfcFieldChanged::Name]
    );
    assert_eq!(find(&edited.guid).project_entity_id, Some(edited_id));
    assert_eq!(find(&removed.guid).kind, IfcChangeKind::Removed);
    assert_eq!(find(&removed.guid).project_entity_id, Some(removed_id));
    assert_eq!(find(&added.guid).kind, IfcChangeKind::Added);
    assert_eq!(find(&added.guid).project_entity_id, None);
    assert_eq!(report.guid_owners[0].entity_id, edited_id);
    assert_eq!(
        report.guid_owners[0].imported_from_sha256.as_deref(),
        Some(original.sha256.as_str())
    );
    assert!(matches!(&restored.model.identities[&edited_id].origin,
        SourceOrigin::Imported {reference,external_id,..} if reference == &original.sha256 && external_id == &edited.guid));

    let before = project.clone();
    let err = promote(&mut project, id, &edited.guid)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&edited.guid)
            && err.contains(&edited_id.to_string())
            && err.contains(&original.sha256),
        "{err}"
    );
    assert_eq!(project, before);
    promote(&mut project, id, &added.guid).unwrap();
    assert_eq!(project.objects.len(), 3);
}

#[test]
fn different_sources_cannot_promote_a_guid_twice_and_the_owner_is_reported() {
    let mut project = empty_project();
    let a = candidate(101, "Pilar", 3.0);
    let id = Uuid::new_v4();
    let first_file = reference(id, 'a', vec![a.clone()]);
    put(&mut project, first_file.clone(), None).unwrap();
    promote(&mut project, id, &a.guid).unwrap();
    let existing = project.objects[0].id;
    let other = Uuid::new_v4();
    put(&mut project, reference(other, 'b', vec![a.clone()]), None).unwrap();
    let reviews = ifc_reference_reviews(&project, &state(&project).unwrap());
    let review = reviews.iter().find(|r| r.reference_id == other).unwrap();
    assert_eq!(review.guid_owners[0].entity_id, existing);
    assert!(review.comparison.is_none());
    let before = project.clone();
    let error = promote(&mut project, other, &a.guid)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(&a.guid)
            && error.contains(&existing.to_string())
            && error.contains(&first_file.sha256)
    );
    assert_eq!(project, before);
}

#[test]
fn same_hash_cannot_claim_foreign_reference_or_different_candidates_and_stale_revision_fails() {
    let mut project = empty_project();
    let id = Uuid::new_v4();
    let a = candidate(101, "Original", 3.0);
    let b = candidate(102, "Outro", 5.0);
    let first = reference(id, 'a', vec![a.clone(), b.clone()]);
    put(&mut project, first.clone(), None).unwrap();
    let before = project.clone();
    assert!(
        put(
            &mut project,
            reference(Uuid::new_v4(), 'a', vec![a.clone()]),
            None
        )
        .is_err()
    );
    assert!(
        put(
            &mut project,
            reference(id, 'a', vec![a.clone()]),
            Some(&first.sha256)
        )
        .is_err()
    );
    assert_eq!(project, before);

    let mut relabelled = reference(id, 'a', vec![b.clone(), a.clone()]);
    relabelled.label = "Nome de exibição".into();
    put(&mut project, relabelled, Some(&first.sha256)).unwrap();
    let data = state(&project).unwrap();
    assert_eq!(data.ifc[0].label, "Nome de exibição");
    assert!(data.ifc_history.is_empty());
    let second = reference(id, 'b', vec![a.clone()]);
    put(&mut project, second.clone(), Some(&first.sha256)).unwrap();
    let before = project.clone();
    let error = put(
        &mut project,
        reference(id, 'c', vec![a.clone()]),
        Some(&first.sha256),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains(&second.sha256) && error.contains(&id.to_string()));
    assert!(
        put(
            &mut project,
            reference(Uuid::new_v4(), 'a', vec![a.clone()]),
            None
        )
        .is_err()
    );
    assert!(
        put(
            &mut project,
            reference(id, 'a', vec![a]),
            Some(&second.sha256)
        )
        .is_err()
    );
    assert_eq!(project, before);
    put(&mut project, first, Some(&second.sha256)).unwrap();
    let data = state(&project).unwrap();
    assert_eq!(data.ifc_history.len(), 2);
    assert_eq!(data.ifc_history[1], second);
}

#[test]
fn refusers_leave_original_state_and_legacy_projects_need_no_history_field() {
    let mut project = empty_project();
    let id = Uuid::new_v4();
    let a = candidate(101, "Original", 3.0);
    let before = project.clone();
    assert!(
        put(
            &mut project,
            reference(id, 'a', vec![candidate(0, "Sem GUID", 3.0)]),
            None
        )
        .is_err()
    );
    assert!(
        put(
            &mut project,
            reference(id, 'a', vec![a.clone(), a.clone()]),
            None
        )
        .is_err()
    );
    assert_eq!(project, before);
    put(&mut project, reference(id, 'a', vec![a]), None).unwrap();
    assert!(
        project.extensions[prumo_domain::precalculation::KEY]
            .get("ifc_history")
            .is_none()
    );
    assert!(state(&project).unwrap().ifc_history.is_empty());
}

#[test]
fn exponential_ifc_coordinates_survive_the_tagged_json_path_without_losing_precision() {
    let mut project = empty_project();
    let id = Uuid::new_v4();
    let mut input = candidate(102, "Pilar próximo à origem", 3.0);
    input.start_m = [1e-7, -2e-6, 0.0];
    let command = PrecalculationEdit::PutIfc {
        reference: reference(id, 'a', vec![input.clone()]),
        expected_sha256: None,
    };
    let serialized = serde_json::to_string(&ModelEdit::EditPrecalculation { command }).unwrap();
    let wire = serde_json::from_str::<serde_json::Value>(&serialized).unwrap();
    let decoded: ModelEdit = serde_json::from_value(wire).unwrap();
    let ModelEdit::EditPrecalculation { command } = decoded else {
        unreachable!()
    };
    stage(&mut project, command).unwrap();
    assert_eq!(state(&project).unwrap().ifc[0].candidates[0], input);
}

#[test]
fn promotion_maps_supported_types_to_real_editable_members_with_explicit_hypotheses() {
    let mut project = empty_project();
    let (material_id, section_id) = seed_hypotheses(&mut project);
    let reference_id = Uuid::new_v4();
    let examples = [
        (
            candidate(101, "Pilar", 3.0),
            "IFCCOLUMN",
            MemberKind::Column,
            [0.0, 0.0, 3.0],
        ),
        (
            candidate(102, "Viga", 4.0),
            "IfcBeam",
            MemberKind::Beam,
            [4.0, 0.0, 0.0],
        ),
        (
            candidate(103, "Barra", 5.0),
            "IFCMEMBER",
            MemberKind::Bar,
            [0.0, 5.0, 0.0],
        ),
    ]
    .map(|(mut source, entity_type, kind, endpoint)| {
        source.entity_type = entity_type.into();
        source.end_m = endpoint;
        (source, kind)
    });
    let mut unsupported = candidate(104, "Referência de instalação", 3.0);
    unsupported.entity_type = "IFCPIPESEGMENT".into();
    let initial = reference(
        reference_id,
        'a',
        examples
            .iter()
            .map(|(source, _)| source.clone())
            .chain([unsupported.clone()])
            .collect(),
    );
    put(&mut project, initial.clone(), None).unwrap();
    assert!(project.objects.is_empty());
    assert!(project.model.analytical_members.is_empty());

    let command = |guid: &str,
                   source_hash: &str,
                   object_id: Uuid,
                   material_id: Uuid,
                   section_id: Uuid,
                   confirm: bool| PrecalculationEdit::PromoteIfcMember {
        reference_id,
        expected_sha256: source_hash.into(),
        guid: guid.into(),
        object_id,
        material_id,
        section_id,
        confirm_hypotheses: confirm,
    };
    let shaft = &examples[0].0;
    let before = project.clone();
    for rejected in [
        command(
            &shaft.guid,
            &initial.sha256,
            Uuid::new_v4(),
            material_id,
            section_id,
            false,
        ),
        command(
            &shaft.guid,
            &"b".repeat(64),
            Uuid::new_v4(),
            material_id,
            section_id,
            true,
        ),
        command(
            &shaft.guid,
            &initial.sha256,
            Uuid::new_v4(),
            Uuid::new_v4(),
            section_id,
            true,
        ),
        command(
            &shaft.guid,
            &initial.sha256,
            Uuid::new_v4(),
            material_id,
            Uuid::new_v4(),
            true,
        ),
        command(
            &unsupported.guid,
            &initial.sha256,
            Uuid::new_v4(),
            material_id,
            section_id,
            true,
        ),
    ] {
        assert!(stage(&mut project, rejected).is_err());
        assert_eq!(project, before);
    }
    for (source, expected_kind) in examples {
        let object_id = Uuid::new_v4();
        stage(
            &mut project,
            command(
                &source.guid,
                &initial.sha256,
                object_id,
                material_id,
                section_id,
                true,
            ),
        )
        .unwrap();
        let object = project.objects.iter().find(|o| o.id == object_id).unwrap();
        assert_eq!(object.start_m.as_array(), source.start_m);
        assert_eq!(object.end_m.as_array(), source.end_m);
        let member = prumo_domain::framing::metadata(object).unwrap().unwrap();
        assert_eq!(member.input.kind, expected_kind);
        assert_eq!(member.input.material_id, material_id);
        assert_eq!(member.input.sections[0].section_id, section_id);
        assert_eq!(member.input.variation, SectionVariation::Constant);
        assert_eq!(member.input.connections, [None, None]);
        assert_eq!(member.member_ids.len(), 1);
        let identity = &project.model.identities[&object.id];
        assert_eq!(identity.ifc_guid.as_ref().unwrap().as_str(), source.guid);
        assert!(
            matches!(&identity.origin, SourceOrigin::Imported { reference, external_id, .. }
            if reference == &initial.sha256 && external_id == &source.guid)
        );
    }
    assert_eq!(project.objects.len(), 3);
    assert_eq!(project.model.analytical_nodes.len(), 6);
    assert!(
        !prumo_domain::precalculation::review(&project)
            .unwrap()
            .calculation_approved
    );
    let reopened: Project = serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened, project);
}
