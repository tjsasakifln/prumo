//! PRU-019: parametric copies, storey copy, batch edit with preview and
//! starter models. The panel emits the shared `edit_patterns` command; the
//! domain validates it and the transaction preview lists affected pieces and
//! results before anything is written.
use crate::UiAction;
use crate::layout::{choose, text_field};
use prumo_domain::catalogue::{CatalogPayload, project_catalogue};
use prumo_domain::model::ModelEdit;
use prumo_domain::patterns::{self, PatternEdit, StarterInput, StarterKind};
use prumo_domain::transactions::TransactionRequest;
use prumo_domain::{Command, Project, framing, layout};
use uuid::Uuid;

pub struct PatternsPanel {
    pub kind: StarterKind,
    pub starter_name: String,
    pub bays_x: String,
    pub bays_y: String,
    pub span_x: String,
    pub span_y: String,
    pub storey_height: String,
    pub storeys: String,
    pub slab_thickness: String,
    pub roof_rise: String,
    pub material: Option<Uuid>,
    pub section: Option<Uuid>,
    pub from_level: Option<Uuid>,
    pub to_level: Option<Uuid>,
    pub copy_name: String,
    pub linked: bool,
    pub stack: bool,
    pub batch_level: Option<Uuid>,
    pub batch_material: Option<Uuid>,
    pub batch_section: Option<Uuid>,
    pub message: String,
}

impl Default for PatternsPanel {
    fn default() -> Self {
        Self {
            kind: StarterKind::House,
            starter_name: "Modelo de partida".into(),
            bays_x: "2".into(),
            bays_y: "2".into(),
            span_x: "5 m".into(),
            span_y: "4 m".into(),
            storey_height: "3 m".into(),
            storeys: "3".into(),
            slab_thickness: "12 cm".into(),
            roof_rise: "1,5 m".into(),
            material: None,
            section: None,
            from_level: None,
            to_level: None,
            copy_name: "Pavimento tipo".into(),
            linked: true,
            stack: true,
            batch_level: None,
            batch_material: None,
            batch_section: None,
            message: String::new(),
        }
    }
}

fn edit(project: &Project, command: PatternEdit) -> Command {
    Command::EditModel {
        expected_revision: project.revision,
        edit: ModelEdit::EditPatterns { command },
    }
}

fn integer(value: &str, label: &str) -> Result<u16, String> {
    value
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("{label}: informe um número inteiro."))
}

impl PatternsPanel {
    fn starter_input(&self) -> Result<StarterInput, String> {
        Ok(StarterInput {
            name: self.starter_name.clone(),
            kind: self.kind,
            bays_x: integer(&self.bays_x, "Vãos em X")?,
            bays_y: integer(&self.bays_y, "Vãos em Y")?,
            span_x: self.span_x.clone(),
            span_y: self.span_y.clone(),
            storey_height: self.storey_height.clone(),
            storeys: integer(&self.storeys, "Pavimentos")?,
            material_id: self.material.ok_or("Escolha o material.")?,
            column_section_id: self.section.ok_or("Escolha a seção.")?,
            beam_section_id: self.section.ok_or("Escolha a seção.")?,
            slab_thickness: self.slab_thickness.clone(),
            roof_rise: self.roof_rise.clone(),
        })
    }

    fn batch_command(&self, project: &Project) -> Result<PatternEdit, String> {
        let level = self
            .batch_level
            .ok_or("Escolha o nível das peças a editar.")?;
        let object_ids = patterns::objects_on_level(project, level).map_err(|e| e.to_string())?;
        if self.batch_material.is_none() && self.batch_section.is_none() {
            return Err("Escolha material ou seção para aplicar em lote.".into());
        }
        // Sections apply to bars only; slabs keep theirs.
        let object_ids = if self.batch_section.is_some() {
            object_ids
                .into_iter()
                .filter(|id| {
                    project
                        .objects
                        .iter()
                        .any(|o| o.id == *id && framing::metadata(o).ok().flatten().is_some())
                })
                .collect()
        } else {
            object_ids
        };
        Ok(PatternEdit::BatchAssign {
            object_ids,
            material_id: self.batch_material,
            section_id: self.batch_section,
            level_map: None,
        })
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Conjuntos, repetição e edição em lote", |ui| {
            ui.label("Cópias recebem novas identidades e guardam a origem. Atualizar pela base nunca altera cópia modificada ou exceção. Nada aqui é cálculo.");
            let materials: Vec<_> = project.model.materials.iter().map(|m| (m.id, m.name.clone())).collect();
            let sections: Vec<_> = project_catalogue(project)
                .map(|c| {
                    c.entries
                        .into_values()
                        .filter_map(|revisions| revisions.last().map(|r| r.entry.clone()))
                        .filter(|e| matches!(e.payload, CatalogPayload::Section { .. }))
                        .map(|e| (e.id, e.name))
                        .collect()
                })
                .unwrap_or_default();
            let levels: Vec<_> = layout::state(project)
                .map(|s| s.levels.into_iter().map(|l| (l.id, l.name)).collect())
                .unwrap_or_default();

            ui.strong("Modelo de partida");
            ui.horizontal(|ui| {
                for (kind, label) in [(StarterKind::House, "Casa"), (StarterKind::Building, "Edifício"), (StarterKind::Warehouse, "Galpão")] {
                    ui.radio_value(&mut self.kind, kind, label);
                }
            });
            text_field(ui, "Nome do modelo de partida", &mut self.starter_name);
            text_field(ui, "Vãos em X", &mut self.bays_x);
            text_field(ui, "Vãos em Y", &mut self.bays_y);
            text_field(ui, "Vão X", &mut self.span_x);
            text_field(ui, "Vão Y", &mut self.span_y);
            text_field(ui, "Altura do pavimento", &mut self.storey_height);
            if self.kind == StarterKind::Building {
                text_field(ui, "Pavimentos", &mut self.storeys);
            }
            text_field(ui, "Espessura da laje", &mut self.slab_thickness);
            if self.kind == StarterKind::Warehouse {
                text_field(ui, "Altura da cumeeira", &mut self.roof_rise);
            }
            choose(ui, "Material do modelo", &mut self.material, &materials, "Escolha");
            choose(ui, "Seção de pilares e vigas", &mut self.section, &sections, "Escolha");
            if ui.button("Criar modelo de partida").clicked() {
                match self.starter_input() {
                    Ok(input) => {
                        actions.push(UiAction::command(edit(project, PatternEdit::CreateStarter { id: Uuid::new_v4(), input })));
                        self.message.clear();
                    }
                    Err(error) => self.message = error,
                }
            }

            ui.separator();
            ui.strong("Copiar pavimento");
            choose(ui, "Pavimento de origem", &mut self.from_level, &levels, "Escolha");
            choose(ui, "Pavimento de destino", &mut self.to_level, &levels, "Escolha");
            text_field(ui, "Nome da cópia", &mut self.copy_name);
            ui.checkbox(&mut self.linked, "Manter vínculo com a base");
            ui.checkbox(&mut self.stack, "Apoiar a cópia nos nós do pavimento de origem");
            if ui.button("Copiar pavimento").clicked() {
                match (self.from_level, self.to_level) {
                    (Some(from), Some(to)) => {
                        actions.push(UiAction::command(edit(project, PatternEdit::CopyLevel {
                            group_id: Uuid::new_v4(),
                            instance_id: Uuid::new_v4(),
                            name: self.copy_name.clone(),
                            from_level_id: from,
                            to_level_id: to,
                            linked: self.linked,
                            stack_on_source: self.stack,
                        })));
                        self.message.clear();
                    }
                    _ => self.message = "Escolha os pavimentos de origem e destino.".into(),
                }
            }

            ui.separator();
            ui.strong("Edição em lote");
            choose(ui, "Nível das peças", &mut self.batch_level, &levels, "Escolha");
            choose(ui, "Novo material", &mut self.batch_material, &materials, "Manter");
            choose(ui, "Nova seção", &mut self.batch_section, &sections, "Manter");
            if let Some(level) = self.batch_level
                && let Ok(ids) = patterns::objects_on_level(project, level)
            {
                ui.label(format!("{} peças selecionadas no nível.", ids.len()));
            }
            ui.horizontal(|ui| {
                if ui.button("Prever lote").clicked() {
                    match self.batch_command(project) {
                        Ok(command) => {
                            let request = TransactionRequest::new(project, vec![edit(project, command)]);
                            actions.push(UiAction::PreviewTransaction(Box::new(request)));
                            self.message = "Prévia preparada: confira peças e resultados afetados antes de aplicar.".into();
                        }
                        Err(error) => self.message = error,
                    }
                }
                if ui.button("Aplicar lote").clicked() {
                    match self.batch_command(project) {
                        Ok(command) => {
                            actions.push(UiAction::command(edit(project, command)));
                            self.message.clear();
                        }
                        Err(error) => self.message = error,
                    }
                }
            });

            ui.separator();
            ui.strong("Conjuntos");
            match patterns::report(project) {
                Ok(report) => {
                    if report.groups.is_empty() {
                        ui.label("Nenhum conjunto repetido.");
                    }
                    for group in &report.groups {
                        ui.label(format!("Conjunto {} com {} instância(s)", group.group.name, group.group.instances.len()));
                        for entry in &group.plan {
                            ui.horizontal(|ui| {
                                ui.label(format!("{} ({}): {}", entry.copy_name, entry.instance_name, entry.action));
                                let exception = entry.action.starts_with("exceção");
                                let label = if exception { format!("Desfazer exceção {}", entry.copy_name) } else { format!("Marcar exceção {}", entry.copy_name) };
                                if ui.button(label).clicked() {
                                    actions.push(UiAction::command(edit(project, PatternEdit::SetException {
                                        instance_id: entry.instance_id,
                                        copy_id: entry.copy_id,
                                        exception: !exception,
                                    })));
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            let command = PatternEdit::Propagate { group_id: group.group.id };
                            if ui.button(format!("Prever atualização {}", group.group.name)).clicked() {
                                let request = TransactionRequest::new(project, vec![edit(project, command.clone())]);
                                actions.push(UiAction::PreviewTransaction(Box::new(request)));
                            }
                            if ui.button(format!("Atualizar pela base {}", group.group.name)).clicked() {
                                actions.push(UiAction::command(edit(project, command)));
                            }
                        });
                    }
                    for starter in &report.starters {
                        ui.collapsing(format!("Partida {}", starter.name), |ui| {
                            ui.label("Hipóteses adotadas:");
                            for item in &starter.hypotheses {
                                ui.label(format!("• {item}"));
                            }
                            ui.label("Dados ainda não definidos:");
                            for item in &starter.undefined {
                                ui.label(format!("• {item}"));
                            }
                        });
                    }
                }
                Err(error) => {
                    ui.label(error.to_string());
                }
            }
            if !self.message.is_empty() {
                ui.label(&self.message);
            }
        });
    }
}
