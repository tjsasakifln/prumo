//! PRU-018: IFC import as identified reference, report of losses and
//! conflicts, and controlled promotion with preview. The host reads the file
//! chosen by the user; the panel only receives its text. Comparison and
//! preview run the same domain functions used by the service and MCP; changes
//! go through the shared `edit_ifc` command.
use crate::UiAction;
use crate::layout::{choose, number, text_field};
use prumo_domain::catalogue::{self, CatalogPayload};
use prumo_domain::identity::IfcGuid;
use prumo_domain::ifc_import::{
    self, ConflictResolution, ConnectionRule, ElementCategory, IfcEdit, ImportDiff, PromotionItem,
    PromotionPreview, PromotionTarget, Resolution, SectionChoice,
};
use prumo_domain::model::{ModelEdit, PhysicalRole};
use prumo_domain::{Command, Project};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Rows listed at once; the full set stays available through inspection.
const MAX_ROWS: usize = 400;

pub struct IfcPanel {
    /// Path typed or chosen on the local computer; read by the host only.
    pub file_path: String,
    pub file_name: String,
    pub content: Option<String>,
    pub source: Option<Uuid>,
    pub diff: Option<ImportDiff>,
    pub decisions: BTreeMap<IfcGuid, Resolution>,
    pub selected: BTreeSet<IfcGuid>,
    pub material: Option<Uuid>,
    pub section_from_profile: bool,
    pub section: Option<Uuid>,
    pub surface_role: PhysicalRole,
    pub use_rule: bool,
    pub tolerance: String,
    pub justification: String,
    pub preview: Option<(u64, Vec<PromotionItem>, PromotionPreview)>,
    pub message: String,
}

impl Default for IfcPanel {
    fn default() -> Self {
        Self {
            file_path: String::new(),
            file_name: String::new(),
            content: None,
            source: None,
            diff: None,
            decisions: BTreeMap::new(),
            selected: BTreeSet::new(),
            material: None,
            section_from_profile: true,
            section: None,
            surface_role: PhysicalRole::AnalyticalSource,
            use_rule: false,
            tolerance: "0,001".into(),
            justification: String::new(),
            preview: None,
            message: String::new(),
        }
    }
}

fn submit(project: &Project, command: IfcEdit, actions: &mut Vec<UiAction>) {
    actions.push(UiAction::command(Command::EditModel {
        expected_revision: project.revision,
        edit: ModelEdit::EditIfc { command },
    }));
}

fn promotable(category: ElementCategory, ifc_type: &str) -> Option<&'static str> {
    match category {
        ElementCategory::Column
        | ElementCategory::Beam
        | ElementCategory::Member
        | ElementCategory::StructuralCurveMember => Some("peça"),
        ElementCategory::Slab | ElementCategory::Wall | ElementCategory::Plate => {
            Some("superfície")
        }
        ElementCategory::Spatial if ifc_type == "IFCBUILDINGSTOREY" => Some("nível"),
        _ => None,
    }
}

impl IfcPanel {
    /// Receives the text read by the host and compares it with the chosen
    /// reference set (or with nothing, for a first import).
    pub fn load(&mut self, project: &Project, name: String, content: String) {
        self.file_name = name;
        self.content = Some(content);
        self.decisions.clear();
        self.compare(project);
    }

    pub fn compare(&mut self, project: &Project) {
        self.diff = None;
        let Some(content) = &self.content else {
            self.message = "Leia um arquivo IFC antes de comparar.".into();
            return;
        };
        match ifc_import::diff_text(project, self.source, content) {
            Ok(diff) => {
                self.message.clear();
                self.diff = Some(diff);
            }
            Err(error) => self.message = error.to_string(),
        }
    }

    fn items(&self, project: &Project, source: Uuid) -> Result<Vec<PromotionItem>, String> {
        let state = ifc_import::state(project).map_err(|e| e.to_string())?;
        let source = state
            .sources
            .iter()
            .find(|s| s.id == source)
            .ok_or("Conjunto IFC não encontrado.")?;
        if self.selected.is_empty() {
            return Err("Selecione ao menos um elemento para promover.".into());
        }
        let mut items = Vec::new();
        for guid in &self.selected {
            let element = source
                .file
                .elements
                .iter()
                .find(|e| &e.guid == guid)
                .ok_or_else(|| format!("{} não está no conjunto.", guid.as_str()))?;
            let target = match promotable(element.category, &element.ifc_type) {
                Some("peça") => PromotionTarget::Member {
                    member_kind: None,
                    material_id: self.material.ok_or("Selecione o material das peças.")?,
                    section: if self.section_from_profile {
                        let label = element.name.clone().unwrap_or_else(|| guid.as_str().into());
                        SectionChoice::FromProfile {
                            entry_id: Uuid::new_v4(),
                            name: format!("{label} (perfil IFC)"),
                        }
                    } else {
                        SectionChoice::Existing {
                            entry_id: self.section.ok_or("Selecione a seção do catálogo.")?,
                        }
                    },
                },
                Some("superfície") => PromotionTarget::Surface {
                    material_id: self
                        .material
                        .ok_or("Selecione o material das superfícies.")?,
                    role: self.surface_role,
                },
                Some(_) => PromotionTarget::Level {},
                None => return Err(format!("{} permanece referência.", guid.as_str())),
            };
            items.push(PromotionItem {
                guid: guid.clone(),
                target,
            });
        }
        Ok(items)
    }

    fn rule(&self) -> Result<Option<ConnectionRule>, String> {
        if !self.use_rule {
            return Ok(None);
        }
        Ok(Some(ConnectionRule {
            tolerance_m: number(&self.tolerance)?,
            justification: self.justification.clone(),
        }))
    }

    fn import_section(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        actions: &mut Vec<UiAction>,
    ) {
        let state = ifc_import::state(project).unwrap_or_default();
        let sources: Vec<_> = state
            .sources
            .iter()
            .map(|s| (s.id, s.name.clone()))
            .collect();
        text_field(ui, "Arquivo IFC no computador", &mut self.file_path);
        ui.horizontal(|ui| {
            if ui.button("Ler arquivo IFC").clicked() {
                actions.push(UiAction::LoadIfcFile(self.file_path.clone()));
            }
            let before = self.source;
            choose(
                ui,
                "Conjunto de referência",
                &mut self.source,
                &sources,
                "Novo conjunto",
            );
            if before != self.source && self.content.is_some() {
                self.decisions.clear();
                self.compare(project);
            }
        });
        let Some(diff) = &self.diff else { return };
        ui.label(format!(
            "{} ({}), unidade {} ({} m), origem: {}",
            diff.declared_schema,
            diff.schema.label(),
            diff.length_unit.name,
            diff.length_unit.metres_per_unit,
            diff.originating_system
        ));
        ui.label(format!(
            "Novos {} | alterados {} | removidos {} | inalterados {} | com dados ausentes {}{}",
            diff.new.len(),
            diff.changed.len(),
            diff.removed.len(),
            diff.unchanged,
            diff.elements_with_missing_data,
            if diff.same_content {
                " | conteúdo idêntico"
            } else {
                ""
            }
        ));
        ui.collapsing("Perdas conhecidas e avisos", |ui| {
            for loss in &diff.losses {
                ui.label(format!("{} ×{}: {}", loss.entity, loss.count, loss.reason));
            }
            for warning in &diff.warnings {
                ui.label(format!("Aviso: {warning}"));
            }
        });
        for change in &diff.changed {
            ui.label(format!(
                "Alterado {} {}: {}",
                change.element.ifc_type,
                change
                    .element
                    .name
                    .as_deref()
                    .unwrap_or(change.element.guid.as_str()),
                change.fields.join(", ")
            ));
        }
        for removed in &diff.removed {
            ui.label(format!(
                "Removido {} {}",
                removed.ifc_type,
                removed.name.as_deref().unwrap_or(removed.guid.as_str())
            ));
        }
        for conflict in &diff.conflicts {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Conflito {}{}: {}",
                    conflict.guid.as_str(),
                    if conflict.local_edit {
                        " (editado no Prumo)"
                    } else {
                        ""
                    },
                    conflict.fields.join(", ")
                ));
                for (decision, label) in [
                    (Resolution::KeepLocal, "Manter objeto do Prumo"),
                    (Resolution::ApplyIncoming, "Aplicar versão do arquivo"),
                ] {
                    if conflict.allowed.contains(&decision) {
                        let chosen = self.decisions.get(&conflict.guid) == Some(&decision);
                        if ui
                            .selectable_label(chosen, format!("{label} {}", conflict.guid.as_str()))
                            .clicked()
                        {
                            self.decisions.insert(conflict.guid.clone(), decision);
                        }
                    }
                }
            });
        }
        let Some(content) = self.content.clone() else {
            return;
        };
        match self.source {
            None => {
                if ui.button("Importar como referência").clicked() {
                    let name = if self.file_name.trim().is_empty() {
                        "Arquivo IFC".into()
                    } else {
                        self.file_name.clone()
                    };
                    let source_id = Uuid::new_v4();
                    submit(
                        project,
                        IfcEdit::Import {
                            source_id,
                            name,
                            content,
                        },
                        actions,
                    );
                    // Promotion continues on the new set once the host applies it.
                    self.source = Some(source_id);
                    self.diff = None;
                }
            }
            Some(source_id) => {
                if ui.button("Reimportar no conjunto").clicked() {
                    let resolutions = self
                        .decisions
                        .iter()
                        .map(|(guid, decision)| ConflictResolution {
                            guid: guid.clone(),
                            decision: *decision,
                        })
                        .collect();
                    submit(
                        project,
                        IfcEdit::Reimport {
                            source_id,
                            content,
                            resolutions,
                        },
                        actions,
                    );
                    self.diff = None;
                    self.decisions.clear();
                }
            }
        }
    }

    fn promotion_section(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        actions: &mut Vec<UiAction>,
    ) {
        let state = ifc_import::state(project).unwrap_or_default();
        let Some(source) = self
            .source
            .and_then(|id| state.sources.iter().find(|s| s.id == id))
        else {
            ui.label("Escolha um conjunto de referência importado para promover elementos.");
            return;
        };
        ui.label(format!(
            "{}: importação {} na revisão {}. Referência não validada como modelo analítico.",
            source.name, source.import_count, source.imported_revision
        ));
        let promoted: BTreeMap<_, _> = source
            .promotions
            .iter()
            .map(|p| (p.guid.clone(), p.object_id))
            .collect();
        for element in source.file.elements.iter().take(MAX_ROWS) {
            let label = format!(
                "{} {} ({})",
                element.ifc_type,
                element.name.as_deref().unwrap_or(element.guid.as_str()),
                element.guid.as_str()
            );
            ui.horizontal_wrapped(|ui| {
                match (
                    promotable(element.category, &element.ifc_type),
                    promoted.get(&element.guid),
                ) {
                    (_, Some(object)) => {
                        ui.label(format!("{label}: promovido ({object})"));
                    }
                    (Some(kind), None) => {
                        let mut on = self.selected.contains(&element.guid);
                        if ui
                            .checkbox(&mut on, format!("Promover {label} como {kind}"))
                            .changed()
                        {
                            if on {
                                self.selected.insert(element.guid.clone());
                            } else {
                                self.selected.remove(&element.guid);
                            }
                            self.preview = None;
                        }
                    }
                    (None, None) => {
                        ui.label(format!(
                            "{label}: {} mantido como referência",
                            element.category.label()
                        ));
                    }
                }
                if !element.missing.is_empty() {
                    ui.label(format!("Ausente: {}", element.missing.join("; ")));
                }
            });
        }
        if source.file.elements.len() > MAX_ROWS {
            ui.label(format!(
                "Mostrando {MAX_ROWS} de {} elementos.",
                source.file.elements.len()
            ));
        }
        let materials: Vec<_> = project
            .model
            .materials
            .iter()
            .map(|m| (m.id, m.name.clone()))
            .collect();
        choose(
            ui,
            "Material da promoção",
            &mut self.material,
            &materials,
            "Selecione material",
        );
        ui.checkbox(
            &mut self.section_from_profile,
            "Autorizar seção a partir do perfil IFC (registrada no catálogo com origem no arquivo)",
        );
        if !self.section_from_profile {
            let catalogue = catalogue::project_catalogue(project).unwrap_or_default();
            let sections: Vec<_> = catalogue
                .entries
                .values()
                .filter_map(|versions| versions.last())
                .filter(|v| matches!(v.entry.payload, CatalogPayload::Section { .. }))
                .map(|v| (v.entry.id, v.entry.name.clone()))
                .collect();
            choose(
                ui,
                "Seção do catálogo",
                &mut self.section,
                &sections,
                "Selecione seção",
            );
        }
        ui.horizontal(|ui| {
            ui.radio_value(
                &mut self.surface_role,
                PhysicalRole::AnalyticalSource,
                "Superfície fonte analítica",
            );
            ui.radio_value(
                &mut self.surface_role,
                PhysicalRole::VisualOnly,
                "Superfície apenas visual",
            );
        });
        ui.checkbox(
            &mut self.use_rule,
            "Ligar extremidades a nós existentes por tolerância explícita",
        );
        if self.use_rule {
            text_field(ui, "Tolerância de ligação (m)", &mut self.tolerance);
            text_field(ui, "Justificativa da ligação", &mut self.justification);
        }
        let source_id = source.id;
        if ui.button("Prévia da promoção").clicked() {
            self.preview = None;
            match self.items(project, source_id).and_then(|items| {
                let rule = self.rule()?;
                ifc_import::preview_promotion(project, source_id, items.clone(), rule)
                    .map(|preview| (items, preview))
                    .map_err(|e| e.to_string())
            }) {
                Ok((items, preview)) => {
                    self.preview = Some((project.revision, items, preview));
                    self.message.clear();
                }
                Err(error) => self.message = error,
            }
        }
        if let Some((revision, items, preview)) = &self.preview {
            ui.label(format!(
                "Prévia: {} objeto(s), {} nó(s), {} barra(s), {} seção(ões) de catálogo, {} nível(is).",
                preview.created_objects.len(),
                preview.created_nodes,
                preview.created_members,
                preview.created_catalogue_entries.len(),
                preview.created_levels.len()
            ));
            for record in &preview.records {
                ui.label(format!(
                    "{} {}: {}",
                    record.ifc_type,
                    record.guid.as_str(),
                    record.hypotheses.join("; ")
                ));
            }
            if *revision != project.revision {
                ui.label("O projeto mudou depois da prévia. Refaça a prévia.");
            } else if ui.button("Aplicar promoção").clicked() {
                match self.rule() {
                    Ok(connection) => {
                        submit(
                            project,
                            IfcEdit::Promote {
                                source_id,
                                items: items.clone(),
                                connection,
                            },
                            actions,
                        );
                        self.selected.clear();
                        self.preview = None;
                    }
                    Err(error) => self.message = error,
                }
            }
        }
        ui.separator();
        if ui.button("Retirar conjunto de referência").clicked() {
            submit(project, IfcEdit::Retire { source_id }, actions);
            self.source = None;
            self.diff = None;
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Importação IFC e promoção", |ui| {
            ui.label("O arquivo entra como referência identificada por GUID, com perdas e dados ausentes listados. Nada vira modelo analítico sem promoção explícita, com material e seção escolhidos. Instalações permanecem referência.");
            self.import_section(ui, project, actions);
            ui.separator();
            self.promotion_section(ui, project, actions);
            if !self.message.is_empty() {
                ui.colored_label(egui::Color32::from_rgb(255, 145, 145), &self.message);
            }
        });
    }
}
