//! Guided preparation before structural calculation. Uses exactly the domain/MCP edits.
use std::collections::BTreeSet;

use egui::{Color32, RichText};
use prumo_domain::model::{ModelEdit, PointInput};
use prumo_domain::precalculation::{
    self, Calibration, DrawingMemberShape, Freedom, MemberEnd, MemberRelease, NodeSupport,
    PrecalculationEdit, RigidLink, Severity,
};
use prumo_domain::transactions::TransactionRequest;
use prumo_domain::{Command, LengthUnit, Project};
use uuid::Uuid;

use crate::UiAction;

#[path = "precalculation_starter.rs"]
mod starter;

#[path = "precalculation_ifc.rs"]
mod ifc_import;

#[path = "precalculation_drawing.rs"]
mod drawing_file;

pub struct PrecalculationPanel {
    basis: Option<(Uuid, u64)>,
    node: Option<Uuid>,
    support_modes: [u8; 6],
    support_stiffness: [f64; 6],
    support_note: String,
    support_rotation: [[f64; 3]; 3],
    rigid_independent: Option<Uuid>,
    rigid_dependent: Option<Uuid>,
    rigid_note: String,
    dxf_source_text: String,
    dxf_label: String,
    dxf_replacement: Option<Uuid>,
    dxf_calibration: [f64; 4],
    dxf_origin_m: [f64; 3],
    drawing_column: bool,
    drawing_column_height_m: f64,
    drawing_material: Option<Uuid>,
    drawing_section: Option<Uuid>,
    member: Option<Uuid>,
    release_end: MemberEnd,
    release_modes: [u8; 6],
    release_stiffness: [f64; 6],
    release_note: String,
    selected: BTreeSet<Uuid>,
    batch_material: Option<Uuid>,
    batch_section: Option<Uuid>,
    batch_level: Option<Uuid>,
    batch_level_offset: String,
    copy_source_level: Option<Uuid>,
    translation_m: [f64; 3],
    linked: bool,
    confirm_batch: bool,
    confirm_promotion: bool,
    ifc_material: Option<Uuid>,
    ifc_section: Option<Uuid>,
    ifc_confirm: bool,
    ifc_reviewed_basis: Option<(Uuid, u64)>,
    starter: starter::StarterForm,
    ifc_import: ifc_import::IfcImportForm,
    drawing_file: drawing_file::DrawingFileForm,
    tab: u8,
}

impl Default for PrecalculationPanel {
    fn default() -> Self {
        Self {
            basis: None,
            node: None,
            support_modes: [1, 1, 1, 0, 0, 0],
            support_stiffness: [1000.0; 6],
            support_note: "Hipótese declarada pelo projetista".into(),
            support_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            rigid_independent: None,
            rigid_dependent: None,
            rigid_note: String::new(),
            dxf_source_text: String::new(),
            dxf_label: "Planta DXF".into(),
            dxf_replacement: None,
            dxf_calibration: [0.0; 4],
            dxf_origin_m: [0.0; 3],
            drawing_column: false,
            drawing_column_height_m: 0.0,
            drawing_material: None,
            drawing_section: None,
            member: None,
            release_end: MemberEnd::Start,
            release_modes: [1, 1, 1, 0, 0, 0],
            release_stiffness: [1000.0; 6],
            release_note: "Liberação explicitamente definida".into(),
            selected: BTreeSet::new(),
            batch_material: None,
            batch_section: None,
            batch_level: None,
            batch_level_offset: "0 m".into(),
            copy_source_level: None,
            translation_m: [0.0, 0.0, 3.0],
            linked: false,
            confirm_batch: false,
            confirm_promotion: false,
            ifc_material: None,
            ifc_section: None,
            ifc_confirm: false,
            ifc_reviewed_basis: None,
            starter: starter::StarterForm::default(),
            ifc_import: ifc_import::IfcImportForm::default(),
            drawing_file: drawing_file::DrawingFileForm::default(),
            tab: 0,
        }
    }
}

impl PrecalculationPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        if let Some((id, revision)) = self.basis {
            if id != project.id {
                *self = Self::default();
            } else if revision != project.revision {
                self.node = None;
                self.member = None;
                self.confirm_batch = false;
                self.confirm_promotion = false;
            }
        }
        self.basis = Some((project.id, project.revision));
        ui.collapsing("Vínculos, referências, lotes e revisão pré-cálculo", |ui| {
            ui.label("As peças e hipóteses são modeladas, não dimensionadas. O projeto não recebe estabilizações artificiais.");
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in ["Vínculos", "Referências", "Edição em lote", "Modelos de partida", "Conferência"].iter().enumerate() {
                    ui.selectable_value(&mut self.tab, tab as u8, *label);
                }
            });
            ui.separator();
            match self.tab {
                0 => self.supports(ui, project, actions),
                1 => self.references(ui, project, actions),
                2 => self.batch(ui, project, actions),
                3 => {
                    if let Some(command) = self.starter.show(ui, project) {
                        Self::preview_edit(actions, project, command);
                    }
                }
                _ => self.review(ui, project),
            }
        });
    }

    fn edit(actions: &mut Vec<UiAction>, project: &Project, command: PrecalculationEdit) {
        actions.push(UiAction::command(Command::EditModel {
            expected_revision: project.revision,
            edit: ModelEdit::EditPrecalculation { command },
        }));
    }

    fn preview_edit(actions: &mut Vec<UiAction>, project: &Project, command: PrecalculationEdit) {
        let operation = Command::EditModel {
            expected_revision: project.revision,
            edit: ModelEdit::EditPrecalculation { command },
        };
        actions.push(UiAction::PreviewTransaction(Box::new(
            TransactionRequest::new(project, vec![operation]),
        )));
    }

    fn freedoms(modes: [u8; 6], stiffness: [f64; 6]) -> [Freedom; 6] {
        std::array::from_fn(|i| match modes[i] {
            1 => Freedom::Fixed {},
            2 => Freedom::Spring {
                stiffness_si: stiffness[i],
            },
            3 => Freedom::CompressionOnly {
                stiffness_si: stiffness[i],
            },
            _ => Freedom::Free {},
        })
    }

    fn release_from_saved(&mut self, release: Option<&MemberRelease>) {
        self.release_modes = [1, 1, 1, 0, 0, 0];
        self.release_stiffness = [1000.0; 6];
        self.release_note = "Liberação explicitamente definida".into();
        if let Some(release) = release {
            for (i, freedom) in release.freedoms.iter().enumerate() {
                self.release_modes[i] = match freedom {
                    Freedom::Free {} => 0,
                    Freedom::Fixed {} => 1,
                    Freedom::Spring { stiffness_si } => {
                        self.release_stiffness[i] = *stiffness_si;
                        2
                    }
                    Freedom::CompressionOnly { stiffness_si } => {
                        self.release_stiffness[i] = *stiffness_si;
                        3
                    }
                };
            }
            self.release_note.clone_from(&release.justification);
        }
    }

    fn degree_inputs(
        ui: &mut egui::Ui,
        modes: &mut [u8; 6],
        stiffness: &mut [f64; 6],
        prefix: &str,
    ) {
        for (i, label) in ["Ux", "Uy", "Uz", "Rx", "Ry", "Rz"].iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(*label);
                egui::ComboBox::from_id_salt(format!("{prefix}-{label}"))
                    .selected_text(["Livre", "Fixo", "Mola", "Unilateral"][modes[i] as usize])
                    .show_ui(ui, |ui| {
                        for (choice, name) in
                            ["Livre", "Fixo", "Mola", "Unilateral"].iter().enumerate()
                        {
                            ui.selectable_value(&mut modes[i], choice as u8, *name);
                        }
                    });
                if modes[i] >= 2 {
                    ui.label(if i < 3 { "N/m" } else { "N.m/rad" });
                    ui.add(egui::DragValue::new(&mut stiffness[i]).speed(10.0));
                }
            });
        }
    }

    fn supports(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        let Ok(saved) = precalculation::state(project) else {
            ui.colored_label(Color32::RED, "Os vínculos do arquivo são inválidos.");
            return;
        };
        ui.heading("Apoios nodais");
        ui.label(
            "Os seis graus de liberdade e a orientação são explícitos. Os valores de mola são SI.",
        );
        egui::ComboBox::from_label("Nó para apoio")
            .selected_text(
                self.node
                    .and_then(|id| project.model.analytical_nodes.iter().find(|n| n.id == id))
                    .map_or("Selecione o nó", |n| n.name.as_str()),
            )
            .show_ui(ui, |ui| {
                for node in &project.model.analytical_nodes {
                    if ui
                        .selectable_value(&mut self.node, Some(node.id), &node.name)
                        .changed()
                    {
                        self.support_modes = [1, 1, 1, 0, 0, 0];
                        self.support_stiffness = [1000.0; 6];
                        self.support_rotation = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
                        self.support_note = "Hipótese declarada pelo projetista".into();
                        let Some(existing) = saved.supports.iter().find(|s| s.node_id == node.id)
                        else {
                            continue;
                        };
                        for (i, value) in existing.freedoms.iter().enumerate() {
                            let (mode, stiffness) = match value {
                                Freedom::Free {} => (0, 0.0),
                                Freedom::Fixed {} => (1, 0.0),
                                Freedom::Spring { stiffness_si } => (2, *stiffness_si),
                                Freedom::CompressionOnly { stiffness_si } => (3, *stiffness_si),
                            };
                            self.support_modes[i] = mode;
                            if mode >= 2 {
                                self.support_stiffness[i] = stiffness;
                            }
                        }
                        self.support_rotation = existing.rotation_to_engineering;
                        self.support_note = existing.justification.clone();
                    }
                }
            });
        ui.collapsing("Orientação 3D dos eixos locais", |ui| {
            ui.label("As colunas são os eixos locais expressos no referencial de engenharia.");
            for (i, row) in self.support_rotation.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    for (j, value) in row.iter_mut().enumerate() {
                        let label = ui.label(format!("R{}{}", i + 1, j + 1));
                        let field = ui.add(egui::DragValue::new(value).speed(0.01));
                        field.labelled_by(label.id);
                    }
                });
            }
            if ui.button("Usar eixos globais").clicked() {
                self.support_rotation = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Hipóteses de partida para apoiar o nó");
            if ui.button("Articulado").clicked() {
                self.support_modes = [1, 1, 1, 0, 0, 0];
                self.support_note = "Apoio articulado: translações fixas e rotações livres".into();
            }
            if ui.button("Engastado").clicked() {
                self.support_modes = [1; 6];
                self.support_note = "Apoio engastado: seis graus de liberdade fixos".into();
            }
            if ui.button("Mola em Uz local").clicked() {
                self.support_modes = [0, 0, 2, 0, 0, 0];
                self.support_note = "Mola em Uz local: conferir rigidez e demais vínculos".into();
            }
        });
        Self::degree_inputs(
            ui,
            &mut self.support_modes,
            &mut self.support_stiffness,
            "support",
        );
        ui.label("Justificativa da hipótese");
        ui.text_edit_singleline(&mut self.support_note);
        if ui
            .add_enabled(self.node.is_some(), egui::Button::new("Gravar apoio"))
            .clicked()
        {
            let node_id = self.node.expect("enabled");
            let id = saved
                .supports
                .iter()
                .find(|s| s.node_id == node_id)
                .map_or_else(Uuid::new_v4, |s| s.id);
            Self::edit(
                actions,
                project,
                PrecalculationEdit::PutSupport {
                    support: NodeSupport {
                        id,
                        node_id,
                        rotation_to_engineering: self.support_rotation,
                        freedoms: Self::freedoms(self.support_modes, self.support_stiffness),
                        justification: self.support_note.clone(),
                    },
                },
            );
        }
        for support in &saved.supports {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "Nó {}: {} restrições",
                    support.node_id,
                    support
                        .freedoms
                        .iter()
                        .filter(|f| !matches!(f, Freedom::Free {}))
                        .count()
                ));
                if ui.small_button("Excluir").clicked() {
                    Self::edit(
                        actions,
                        project,
                        PrecalculationEdit::RemoveSupport { id: support.id },
                    );
                }
            });
        }
        ui.separator();
        ui.heading("Liberações de extremidade");
        ui.label("Os seis graus de liberdade abaixo usam os eixos locais da barra.");
        let former_target = (self.member, self.release_end);
        egui::ComboBox::from_label("Barra")
            .selected_text(
                self.member
                    .and_then(|id| project.model.analytical_members.iter().find(|m| m.id == id))
                    .map_or("Selecione uma barra", |m| m.name.as_str()),
            )
            .show_ui(ui, |ui| {
                for member in &project.model.analytical_members {
                    ui.selectable_value(&mut self.member, Some(member.id), &member.name);
                }
            });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.release_end, MemberEnd::Start, "Início");
            ui.selectable_value(&mut self.release_end, MemberEnd::End, "Fim");
        });
        if former_target != (self.member, self.release_end) {
            let selected_release = saved.releases.iter().find(|release| {
                Some(release.member_id) == self.member && release.end == self.release_end
            });
            self.release_from_saved(selected_release);
        }
        Self::degree_inputs(
            ui,
            &mut self.release_modes,
            &mut self.release_stiffness,
            "release",
        );
        ui.label("Justificativa");
        ui.text_edit_singleline(&mut self.release_note);
        if ui
            .add_enabled(self.member.is_some(), egui::Button::new("Gravar liberação"))
            .clicked()
        {
            let member_id = self.member.expect("enabled");
            let id = saved
                .releases
                .iter()
                .find(|r| r.member_id == member_id && r.end == self.release_end)
                .map_or_else(Uuid::new_v4, |r| r.id);
            Self::edit(
                actions,
                project,
                PrecalculationEdit::PutRelease {
                    release: MemberRelease {
                        id,
                        member_id,
                        end: self.release_end,
                        freedoms: Self::freedoms(self.release_modes, self.release_stiffness),
                        justification: self.release_note.clone(),
                    },
                },
            );
        }
        for release in &saved.releases {
            ui.horizontal(|ui| {
                ui.label(format!("{}: {:?}", release.member_id, release.end));
                if ui.small_button("Excluir").clicked() {
                    Self::edit(
                        actions,
                        project,
                        PrecalculationEdit::RemoveRelease { id: release.id },
                    );
                }
            });
        }
        ui.separator();
        ui.heading("Ligações rígidas");
        ui.label("Os seis graus de liberdade ficam vinculados. A excentricidade vem da posição real entre os nós.");
        for (label, selected) in [
            ("Nó independente", &mut self.rigid_independent),
            ("Nó dependente", &mut self.rigid_dependent),
        ] {
            egui::ComboBox::from_label(label)
                .selected_text(
                    selected
                        .and_then(|id| {
                            project
                                .model
                                .analytical_nodes
                                .iter()
                                .find(|node| node.id == id)
                        })
                        .map_or("Selecione o nó", |node| &node.name),
                )
                .show_ui(ui, |ui| {
                    for node in &project.model.analytical_nodes {
                        ui.selectable_value(selected, Some(node.id), &node.name);
                    }
                });
        }
        ui.label("Justificativa da ligação");
        ui.text_edit_singleline(&mut self.rigid_note);
        if let (Some(independent_node_id), Some(dependent_node_id)) =
            (self.rigid_independent, self.rigid_dependent)
            && ui.button("Conferir nova ligação rígida").clicked()
        {
            Self::preview_edit(
                actions,
                project,
                PrecalculationEdit::PutRigidLink {
                    link: RigidLink {
                        id: Uuid::new_v4(),
                        independent_node_id,
                        dependent_node_id,
                        justification: self.rigid_note.clone(),
                    },
                },
            );
        }
        for link in &saved.rigid_links {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} para {}; Ux, Uy, Uz, Rx, Ry, Rz; excentricidade {:?} m",
                    link.dependent_node_id,
                    link.independent_node_id,
                    link.eccentricity_m(project).unwrap_or_default()
                ));
                if ui.small_button("Excluir ligação rígida").clicked() {
                    Self::edit(
                        actions,
                        project,
                        PrecalculationEdit::RemoveRigidLink { id: link.id },
                    );
                }
            });
        }
    }

    fn references(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        let Ok(saved) = precalculation::state(project) else {
            return;
        };
        ui.heading("Referências de desenho e IFC");
        ui.checkbox(&mut self.confirm_promotion,
            "Conferi a geometria, as duas cotas, o posicionamento e a finalidade do elemento selecionado");
        ui.label("Referências não são peças de cálculo. O DXF textual pode ser lido aqui. PDF, imagens e IFC ainda usam candidatos fornecidos pelo usuário.");
        ui.collapsing("Importar DXF textual", |ui| {
            ui.label("Cole o conteúdo do DXF textual em UTF-8 ou ASCII. O Prumo guarda o conteúdo original e calcula o SHA. Nenhum caminho do sistema é lido.");
            egui::ComboBox::from_label("Destino do DXF")
                .selected_text(self.dxf_replacement.and_then(|id| saved.drawings.iter().find(|d| d.id == id)).map_or("Nova referência", |d| d.label.as_str()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.dxf_replacement, None, "Nova referência");
                    for drawing in saved.drawings.iter().filter(|d| d.format == precalculation::ReferenceFormat::Dxf) {
                        if ui.selectable_value(&mut self.dxf_replacement, Some(drawing.id), &drawing.label).changed() {
                            self.dxf_label.clone_from(&drawing.label);
                            self.dxf_calibration = [drawing.calibration.measured_a, drawing.calibration.actual_a_m, drawing.calibration.measured_b, drawing.calibration.actual_b_m];
                            self.dxf_origin_m = drawing.origin_m;
                        }
                    }
                });
            let label = ui.label("Nome da referência DXF");
            ui.text_edit_singleline(&mut self.dxf_label).labelled_by(label.id);
            let label = ui.label("Conteúdo do arquivo DXF");
            ui.text_edit_multiline(&mut self.dxf_source_text).labelled_by(label.id);
            for (value, name) in self.dxf_calibration.iter_mut().zip(["Medida A no desenho", "Cota A real (m)", "Medida B no desenho", "Cota B real (m)"]) {
                ui.horizontal(|ui| {
                    let label = ui.label(name);
                    let input = ui.add(egui::DragValue::new(value).speed(0.01));
                    input.labelled_by(label.id);
                });
            }
            ui.horizontal_wrapped(|ui| {
                for (value, axis) in self.dxf_origin_m.iter_mut().zip(["X", "Y", "Z"]) {
                    let label = ui.label(format!("Origem {axis} (m)"));
                    let input = ui.add(egui::DragValue::new(value).speed(0.01));
                    input.labelled_by(label.id);
                }
            });
            let calibration = Calibration { measured_a: self.dxf_calibration[0], actual_a_m: self.dxf_calibration[1], measured_b: self.dxf_calibration[2], actual_b_m: self.dxf_calibration[3] };
            let can_import = calibration.factors().is_ok() && !self.dxf_source_text.is_empty()
                && self.dxf_source_text.len() <= prumo_domain::dxf_reference::MAX_DXF_BYTES;
            if ui.add_enabled(can_import, egui::Button::new("Conferir importação DXF")).clicked() {
                let previous = self.dxf_replacement.and_then(|id| saved.drawings.iter().find(|d| d.id == id));
                Self::preview_edit(actions, project, PrecalculationEdit::ImportDxf {
                    id: previous.map_or_else(Uuid::new_v4, |d| d.id),
                    label: self.dxf_label.clone(),
                    source_text: self.dxf_source_text.clone(),
                    expected_sha256: previous.map(|d| d.sha256.clone()),
                    calibration,
                    origin_m: self.dxf_origin_m,
                });
            }
        });
        if !saved.drawings.is_empty() {
            let sections = prumo_domain::catalogue::project_catalogue(project)
                .map(|catalogue| {
                    catalogue
                        .entries
                        .into_iter()
                        .filter_map(|(id, versions)| {
                            let entry = &versions.last()?.entry;
                            matches!(
                                &entry.payload,
                                prumo_domain::catalogue::CatalogPayload::Section { .. }
                            )
                            .then(|| (id, entry.name.clone()))
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            ui.collapsing(
                "Definir material, seção e tipo da peça paramétrica",
                |ui| {
                    egui::ComboBox::from_label("Material da peça de referência")
                        .selected_text(
                            self.drawing_material
                                .and_then(|id| {
                                    project.model.materials.iter().find(|item| item.id == id)
                                })
                                .map_or("Selecione o material", |item| item.name.as_str()),
                        )
                        .show_ui(ui, |ui| {
                            for item in &project.model.materials {
                                ui.selectable_value(
                                    &mut self.drawing_material,
                                    Some(item.id),
                                    &item.name,
                                );
                            }
                        });
                    egui::ComboBox::from_label("Seção da peça de referência")
                        .selected_text(
                            self.drawing_section
                                .and_then(|id| sections.iter().find(|item| item.0 == id))
                                .map_or("Selecione a seção", |item| item.1.as_str()),
                        )
                        .show_ui(ui, |ui| {
                            for (id, name) in &sections {
                                ui.selectable_value(&mut self.drawing_section, Some(*id), name);
                            }
                        });
                    ui.selectable_value(&mut self.drawing_column, false, "Viga no eixo do traço");
                    ui.selectable_value(
                        &mut self.drawing_column,
                        true,
                        "Pilar vertical na primeira ponta do traço",
                    );
                    if self.drawing_column {
                        let label = ui.label("Altura do pilar (m)");
                        ui.add(egui::DragValue::new(&mut self.drawing_column_height_m).speed(0.05))
                            .labelled_by(label.id);
                    }
                },
            );
        }
        if let Some(command) = self.drawing_file.show(ui) {
            Self::preview_edit(actions, project, command);
        }
        for drawing in &saved.drawings {
            if let Some(record) = saved.drawing_files.get(&drawing.id) {
                let mut command = None;
                ui.collapsing(format!("Leitura e contornos de {}", drawing.label), |ui| {
                    command = self.drawing_file.show_reference(
                        ui,
                        project,
                        drawing,
                        record,
                        self.drawing_material,
                    );
                });
                if let Some(command) = command {
                    Self::preview_edit(actions, project, command);
                }
            }
            let discrepancy = drawing
                .calibration
                .factors()
                .map(|(_, _, d)| d)
                .unwrap_or(f64::INFINITY);
            ui.collapsing(
                format!(
                    "{} | {:?} | diferença {:.2}%",
                    drawing.label,
                    drawing.format,
                    discrepancy * 100.0
                ),
                |ui| {
                    ui.label(format!("SHA: {}", drawing.sha256));
                    if let Some(dxf) = saved.dxf_records.get(&drawing.id) {
                        ui.label(dxf.units.metres_per_unit.map_or_else(|| "Unidade original ausente ou sem conversão conhecida. Confira as duas cotas.".into(), |scale| format!("Unidade indicada no DXF: {scale} m por unidade. A promoção usa as cotas conferidas.")));
                        for layer in dxf.layers.iter().filter(|item| item.off || item.frozen) {
                            ui.label(format!("Camada oculta: {}", layer.name));
                        }
                        for (reason, count) in &dxf.omissions {
                            ui.label(format!("Não convertido: {reason} ({count})"));
                        }
                    }
                    for trace in &drawing.traces {
                        ui.horizontal(|ui| {
                            ui.label(format!("Camada {} | traço {}", trace.layer, trace.id));
                            ui.label(format!(
                                "Origem {:?} até {:?} nas unidades da referência",
                                trace.a, trace.b
                            ));
                            if ui
                                .add_enabled(
                                    self.confirm_promotion && discrepancy <= 0.01 && trace.visible,
                                    egui::Button::new("Promover com dimensões conferidas"),
                                )
                                .clicked()
                            {
                                Self::preview_edit(
                                    actions,
                                    project,
                                    PrecalculationEdit::PromoteDrawing {
                                        reference_id: drawing.id,
                                        trace_id: trace.id,
                                        name: format!("Traço {}", trace.id),
                                        material_id: None,
                                        confirm_dimensions: true,
                                    },
                                );
                                self.confirm_promotion = false;
                            }
                            if let (Some(material_id), Some(section_id)) = (self.drawing_material, self.drawing_section)
                                && ui.add_enabled(self.confirm_promotion && discrepancy <= 0.01 && trace.visible && (!self.drawing_column || self.drawing_column_height_m > 1e-6), egui::Button::new("Conferir peça paramétrica")).clicked()
                            {
                                Self::preview_edit(actions, project, PrecalculationEdit::PromoteDrawingMember {
                                    reference_id: drawing.id, trace_id: trace.id, member_id: Uuid::new_v4(),
                                    name: format!("{} de referência {}", if self.drawing_column { "Pilar" } else { "Viga" }, trace.id),
                                    shape: if self.drawing_column { DrawingMemberShape::Column { height_m: self.drawing_column_height_m } } else { DrawingMemberShape::Beam {} },
                                    material_id, section_id, confirm_dimensions: true,
                                });
                                self.confirm_promotion = false;
                            }
                        });
                    }
                },
            );
        }
        if !saved.ifc.is_empty() {
            let basis = (project.id, project.revision);
            if self.ifc_reviewed_basis != Some(basis) {
                self.ifc_confirm = false;
                self.ifc_reviewed_basis = Some(basis);
            }
            ui.heading("Hipóteses para promover IFC");
            ui.label("O eixo candidato veio da referência declarada. Escolha seção e material explícitos. A promoção não presume vínculos com outras peças nem aprova cálculo.");
            ui.label("O eixo informado será centroidal, com seção constante, rotação de seção de 0° e excentricidade nula. Confira e edite a peça se a origem exigir outras hipóteses.");
            let material_options = project
                .model
                .materials
                .iter()
                .map(|material| (material.id, material.name.clone()))
                .collect::<Vec<_>>();
            let sections = prumo_domain::catalogue::project_catalogue(project).unwrap_or_default();
            let section_options = sections
                .entries
                .values()
                .filter_map(|versions| versions.last())
                .filter(|version| {
                    matches!(
                        version.entry.payload,
                        prumo_domain::catalogue::CatalogPayload::Section { .. }
                    )
                })
                .map(|version| (version.entry.id, version.entry.name.clone()))
                .collect::<Vec<_>>();
            let old_material = self.ifc_material;
            let old_section = self.ifc_section;
            Self::choose_ifc_input(
                ui,
                "Material para a promoção IFC",
                &mut self.ifc_material,
                &material_options,
            );
            Self::choose_ifc_input(
                ui,
                "Seção para a promoção IFC",
                &mut self.ifc_section,
                &section_options,
            );
            if old_material != self.ifc_material || old_section != self.ifc_section {
                self.ifc_confirm = false;
            }
            ui.checkbox(&mut self.ifc_confirm, "Conferi eixo, material, seção, orientação e vínculos ainda não definidos da candidata IFC");
        }
        if let Some(command) = self.ifc_import.show(ui, project) {
            Self::preview_edit(actions, project, command);
        }
        let ifc_reviews = precalculation::ifc_reference_reviews(project, &saved);
        for (source, review) in saved.ifc.iter().zip(ifc_reviews) {
            ui.collapsing(
                format!(
                    "IFC {:?}: {} | {} candidatos",
                    source.schema,
                    source.label,
                    source.candidates.len()
                ),
                |ui| {
                    ui.label(format!("SHA da origem: {}", source.sha256));
                    if let Some(reading) = saved.ifc_readings.get(&source.id) {
                        ifc_import::show_reading(ui, reading);
                    }
                    ui.label("Geometria proposta, sem validação de conexão analítica.");
                    ui.label(format!("Entidades não interpretadas: {}", source.unknown_entity_count));
                    if let Some(comparison) = &review.comparison {
                        ui.label(format!(
                            "Revisão anterior {} | {:?} | {} entidades não interpretadas",
                            comparison.previous_sha256, comparison.previous_schema,
                            comparison.previous_unknown_entity_count
                        ));
                        ui.label(format!(
                            "{} adições, {} alterações, {} remoções, {} sem mudança. {} revisões anteriores preservadas.",
                            comparison.added, comparison.changed, comparison.removed, comparison.unchanged,
                            review.archived_revisions
                        ));
                        ui.collapsing("Conferir mudanças desta revisão IFC", |ui| {
                            for change in comparison.changes.iter().take(40) {
                                use precalculation::{IfcChangeKind, IfcFieldChanged};
                                let status = match change.kind {
                                    IfcChangeKind::Added => "Adicionado",
                                    IfcChangeKind::Changed => "Alterado",
                                    IfcChangeKind::Removed => "Removido da referência",
                                };
                                let fields = change.fields_changed.iter().map(|field| match field {
                                    IfcFieldChanged::Geometry => "geometria",
                                    IfcFieldChanged::Name => "nome",
                                    IfcFieldChanged::EntityType => "tipo IFC",
                                }).collect::<Vec<_>>().join(", ");
                                let detail = if fields.is_empty() { String::new() } else { format!(" | {fields}") };
                                ui.label(format!("{status}: {} | {}{detail}", change.name, change.guid));
                                if let Some(id) = change.project_entity_id {
                                    ui.label(format!("Identidade existente preservada: {id}"));
                                }
                            }
                            if comparison.changes.len() > 40 {
                                ui.label("Mostrando 40 mudanças. Consulte a lista completa pelo MCP.");
                            }
                        });
                    }
                    for candidate in &source.candidates {
                        let owner = review.guid_owners.binary_search_by(|owner| owner.guid.cmp(&candidate.guid))
                            .ok().map(|index| &review.guid_owners[index]);
                        ui.horizontal(|ui| {
                            ui.label(format!("{} | {}", candidate.name, candidate.guid));
                            ui.label(&candidate.entity_type);
                            ui.label(format!("Eixo em metros: {:?} a {:?}", candidate.start_m, candidate.end_m));
                            if let Some(owner) = owner {
                                let status = if owner.retired { "retirada" } else { "ativa" };
                                ui.label(format!("GUID já associado à identidade {status} {}", owner.entity_id));
                                return;
                            }
                            if precalculation::ifc_member_kind(&candidate.entity_type).is_none() {
                                ui.label("Somente referência");
                                return;
                            }
                            if ui
                                .add_enabled(
                                    self.ifc_confirm && self.ifc_material.is_some() && self.ifc_section.is_some(),
                                    egui::Button::new("Conferir promoção paramétrica IFC"),
                                )
                                .clicked()
                                && let (Some(material_id), Some(section_id)) = (self.ifc_material, self.ifc_section)
                            {
                                Self::preview_edit(
                                    actions,
                                    project,
                                    PrecalculationEdit::PromoteIfcMember {
                                        reference_id: source.id,
                                        expected_sha256: source.sha256.clone(),
                                        guid: candidate.guid.clone(),
                                        object_id: Uuid::new_v4(),
                                        material_id,
                                        section_id,
                                        confirm_hypotheses: true,
                                    },
                                );
                                self.ifc_confirm = false;
                            }
                        });
                    }
                },
            );
        }
        if saved.drawings.is_empty() && saved.ifc.is_empty() {
            ui.label("Nenhuma referência registrada.");
        }
    }

    fn choose_ifc_input(
        ui: &mut egui::Ui,
        label: &str,
        selected: &mut Option<Uuid>,
        options: &[(Uuid, String)],
    ) {
        if selected.is_some_and(|selected| !options.iter().any(|(id, _)| *id == selected)) {
            *selected = None;
        }
        let name = selected
            .and_then(|selected| options.iter().find(|(id, _)| *id == selected))
            .map_or("Selecione", |(_, name)| name.as_str());
        egui::ComboBox::from_label(label)
            .selected_text(name)
            .show_ui(ui, |ui| {
                ui.selectable_value(selected, None, "Selecione");
                for (id, name) in options {
                    ui.selectable_value(selected, Some(*id), name);
                }
            });
    }

    fn batch(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.heading("Selecionar peças para edição");
        for obj in &project.objects {
            let mut checked = self.selected.contains(&obj.id);
            if ui.checkbox(&mut checked, &obj.name).changed() {
                if checked {
                    self.selected.insert(obj.id);
                } else {
                    self.selected.remove(&obj.id);
                }
            }
        }
        ui.label(format!(
            "{} selecionadas. Cópias de geradores complexos requerem o comando próprio.",
            self.selected.len()
        ));
        egui::ComboBox::from_label("Aplicar material")
            .selected_text(
                self.batch_material
                    .and_then(|id| project.model.materials.iter().find(|m| m.id == id))
                    .map_or("Sem material", |m| m.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.batch_material, None, "Sem material");
                for m in &project.model.materials {
                    ui.selectable_value(&mut self.batch_material, Some(m.id), &m.name);
                }
            });
        if let Ok(catalogue) = prumo_domain::catalogue::project_catalogue(project) {
            let sections = catalogue
                .entries
                .values()
                .filter_map(|versions| versions.last())
                .filter(|version| {
                    matches!(
                        &version.entry.payload,
                        prumo_domain::catalogue::CatalogPayload::Section { .. }
                    )
                })
                .collect::<Vec<_>>();
            egui::ComboBox::from_label("Aplicar seção em todas as estações das peças selecionadas")
                .selected_text(
                    self.batch_section
                        .and_then(|id| sections.iter().find(|item| item.entry.id == id))
                        .map_or("Selecione a seção", |item| item.entry.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    for item in sections {
                        ui.selectable_value(
                            &mut self.batch_section,
                            Some(item.entry.id),
                            &item.entry.name,
                        );
                    }
                });
        }
        if let Ok(context) = prumo_domain::layout::state(project) {
            egui::ComboBox::from_label("Nível para as peças selecionadas")
                .selected_text(
                    self.batch_level
                        .and_then(|id| context.levels.iter().find(|item| item.id == id))
                        .map_or("Selecione o nível", |item| item.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    for level in &context.levels {
                        ui.selectable_value(&mut self.batch_level, Some(level.id), &level.name);
                    }
                });
            let label = ui.label("Afastamento vertical do nível (com unidade)");
            ui.text_edit_singleline(&mut self.batch_level_offset)
                .labelled_by(label.id);
            egui::ComboBox::from_label("Pavimento de origem da cópia")
                .selected_text(
                    self.copy_source_level
                        .and_then(|id| context.levels.iter().find(|item| item.id == id))
                        .map_or("Selecione o pavimento de origem", |item| item.name.as_str()),
                )
                .show_ui(ui, |ui| {
                    for level in &context.levels {
                        ui.selectable_value(
                            &mut self.copy_source_level,
                            Some(level.id),
                            &level.name,
                        );
                    }
                });
            ui.label("A cópia de pavimento leva as peças selecionadas ao nível escolhido acima, com novas identidades. Materiais, seções, eixos e níveis são partilhados. Apoios, liberações e cargas da seleção são copiados; vínculo a peça fora da seleção é recusado. Com vínculo paramétrico, a atualização das cópias vinculadas recria os geradores da origem no nível de destino e preserva as cópias editadas localmente.");
        }
        ui.label("Deslocamento da cópia (m)");
        ui.horizontal(|ui| {
            for i in 0..3 {
                ui.add(egui::DragValue::new(&mut self.translation_m[i]).speed(0.1));
            }
        });
        ui.checkbox(
            &mut self.linked,
            "Registrar vínculo paramétrico com a origem (cópias e pavimento)",
        );
        ui.checkbox(
            &mut self.confirm_batch,
            "Conferi as peças e a alteração proposta",
        );
        let enabled = self.confirm_batch && !self.selected.is_empty() && self.selected.len() <= 500;
        ui.horizontal(|ui| {
            if let Some(level_id) = self.batch_level
                && ui
                    .add_enabled(enabled, egui::Button::new("Conferir alteração de nível"))
                    .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::SetLevelBatch {
                        object_ids: self.selected.iter().copied().collect(),
                        level_id,
                        offset: self.batch_level_offset.clone(),
                    },
                );
                self.confirm_batch = false;
            }
            if let Some(section_id) = self.batch_section
                && ui
                    .add_enabled(enabled, egui::Button::new("Conferir alteração de seção"))
                    .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::SetFramingSectionBatch {
                        object_ids: self.selected.iter().copied().collect(),
                        section_id,
                    },
                );
                self.confirm_batch = false;
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Conferir alteração de material"))
                .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::SetMaterialBatch {
                        object_ids: self.selected.iter().copied().collect(),
                        material_id: self.batch_material,
                    },
                );
                self.confirm_batch = false;
            }
            if let (Some(source_level_id), Some(target_level_id)) =
                (self.copy_source_level, self.batch_level)
                && ui
                    .add_enabled(enabled, egui::Button::new("Conferir cópia de pavimento"))
                    .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::CopyLevel {
                        source_level_id,
                        target_level_id,
                        object_ids: self.selected.iter().copied().collect(),
                        linked: self.linked,
                    },
                );
                self.confirm_batch = false;
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Conferir cópias"))
                .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::CopyBatch {
                        object_ids: self.selected.iter().copied().collect(),
                        translation: PointInput {
                            values: self.translation_m,
                            unit: LengthUnit::Metre,
                        },
                        linked: self.linked,
                    },
                );
                self.confirm_batch = false;
            }
            if ui
                .add_enabled(
                    enabled,
                    egui::Button::new("Conferir atualização das cópias vinculadas"),
                )
                .clicked()
            {
                Self::preview_edit(
                    actions,
                    project,
                    PrecalculationEdit::RefreshLinkedCopies {
                        source_ids: self.selected.iter().copied().collect(),
                    },
                );
                self.confirm_batch = false;
            }
        });
        if let Ok(saved) = precalculation::state(project) {
            for copy in saved
                .instances
                .iter()
                .filter(|item| item.linked && self.selected.contains(&item.source_id))
            {
                ui.label(format!(
                    "Cópia {} da origem {}: {}",
                    copy.object_id,
                    copy.source_id,
                    if copy.overridden {
                        "exceção local preservada"
                    } else if copy.translation_m.is_none() {
                        "cópia antiga sem deslocamento registrado"
                    } else {
                        "disponível para atualizar"
                    }
                ));
            }
        }
        if let Ok(saved) = precalculation::state(project)
            && !saved.storey_hypotheses.is_empty()
        {
            let local = saved
                .storey_hypotheses
                .iter()
                .filter(|item| item.overridden)
                .count();
            ui.label(format!(
                "Apoios, liberações, ligações rígidas e cargas de cópias vinculadas: {} acompanham a origem na atualização; {} com exceção local preservada.",
                saved.storey_hypotheses.len() - local,
                local
            ));
        }
        ui.label("A prévia indica cada objeto afetado e eventuais resultados invalidados. Confira e aplique no painel de transações, no início da página. Desfazer permanece disponível no histórico.");
    }

    fn review(&mut self, ui: &mut egui::Ui, project: &Project) {
        ui.heading("Conferência orientada antes do cálculo");
        let Ok(report) = precalculation::review(project) else {
            ui.colored_label(Color32::RED, "Não foi possível inspecionar o modelo.");
            return;
        };
        ui.label(format!(
            "Projeto {} | revisão {}",
            report.project_id, report.revision
        ));
        for stage in &report.stages {
            ui.separator();
            ui.strong(stage.to_uppercase());
            for finding in report.findings.iter().filter(|f| &f.stage == stage) {
                let color = match finding.severity {
                    Severity::Blocker => Color32::from_rgb(255, 127, 127),
                    Severity::Warning => Color32::YELLOW,
                    Severity::Info => Color32::LIGHT_GRAY,
                };
                ui.label(RichText::new(&finding.explanation).color(color));
                if let Some(id) = finding.entity_id {
                    ui.label(format!("Elemento: {}", id));
                }
                ui.label(format!("Impacto: {}", finding.consequence));
                ui.label(format!("Correção: {}", finding.suggested_action));
            }
        }
        ui.separator();
        ui.label(if report.ready_for_engineering_calculation {
            "Modelo sem impedimentos nesta conferência parcial. Cálculo ainda indisponível."
        } else {
            "Revisão bloqueada: há dados ou condições de contorno a corrigir."
        });
        ui.colored_label(
            Color32::YELLOW,
            "Esta conferência não aprova esforços, estabilidade, resistência ou projeto executivo.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_a_saved_release_preserves_its_six_freedoms_and_stiffness() {
        let mut panel = PrecalculationPanel::default();
        let saved = MemberRelease {
            id: Uuid::new_v4(),
            member_id: Uuid::new_v4(),
            end: MemberEnd::End,
            freedoms: [
                Freedom::Fixed {},
                Freedom::Spring {
                    stiffness_si: 87500.0,
                },
                Freedom::CompressionOnly { stiffness_si: 5.5 },
                Freedom::Free {},
                Freedom::Spring {
                    stiffness_si: 123.0,
                },
                Freedom::Fixed {},
            ],
            justification: "Vínculo existente".into(),
        };
        panel.release_from_saved(Some(&saved));
        assert_eq!(panel.release_note, saved.justification);
        panel.release_note = "Nova justificativa".into();
        assert_eq!(
            PrecalculationPanel::freedoms(panel.release_modes, panel.release_stiffness),
            saved.freedoms
        );
        panel.release_from_saved(None);
        assert_eq!(panel.release_modes, [1, 1, 1, 0, 0, 0]);
        assert_eq!(panel.release_stiffness, [1000.0; 6]);
    }
}
