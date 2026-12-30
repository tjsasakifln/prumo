//! PRU-017: CAD, PDF and image references with checkable scale.
//! The panel emits the shared `edit_references` command; previews call the same
//! domain functions as the MCP tools. A reference is never a structural piece.
use crate::UiAction;
use crate::layout::{choose, number, text_field};
use prumo_domain::catalogue::{self, CatalogPayload};
use prumo_domain::references::{
    self, CalibrationInput, CalibrationMode, CheckStatus, ConversionInput, ConversionItem,
    ConversionPreview, DimensionCheck, DistanceInput, DrawingUnit, LengthValue, PlacementInput,
    ReferenceEdit, ReferenceInspection, TraceInput, VectorizationReport, VectorizeOptions,
};
use prumo_domain::units::PointInput;
use prumo_domain::{Command, LengthUnit, Project, model::ModelEdit};
use uuid::Uuid;

/// Host request: the desktop reads the chosen local file and sends its bytes
/// through the common `import` command. The UI never reads files itself.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceImportRequest {
    pub id: Uuid,
    pub path: String,
    pub name: String,
    pub unit: Option<DrawingUnit>,
    pub paper_scale_denominator: Option<f64>,
}

pub struct ReferencePanel {
    pub path: String,
    pub name: String,
    pub unit: Option<DrawingUnit>,
    pub paper_scale: String,
    pub selected: Option<Uuid>,
    pub chosen_unit: DrawingUnit,
    pub mode: CalibrationMode,
    /// Two known distances: a.x, a.y, b.x, b.y and real length with unit.
    pub distances: [[String; 5]; 2],
    pub use_second: bool,
    pub anchor: [String; 2],
    pub origin: [String; 3],
    pub rotation: String,
    pub translation: [String; 3],
    pub move_rotation: String,
    pub check: [String; 6],
    pub threshold: String,
    pub min_length: String,
    pub vectorization: Option<VectorizationReport>,
    pub material: Option<Uuid>,
    pub section: Option<Uuid>,
    pub columns: String,
    pub beams: String,
    pub slabs: String,
    pub height: String,
    pub base_offset: String,
    pub thickness: String,
    pub accept_differences: bool,
    pub preview: Option<(ConversionInput, ConversionPreview)>,
    pub message: String,
}

impl Default for ReferencePanel {
    fn default() -> Self {
        let distance = || ["0".into(), "0".into(), "0".into(), "0".into(), "1 m".into()];
        Self {
            path: String::new(),
            name: "Referência".into(),
            unit: None,
            paper_scale: String::new(),
            selected: None,
            chosen_unit: DrawingUnit::Millimetre,
            mode: CalibrationMode::Uniform,
            distances: [distance(), distance()],
            use_second: false,
            anchor: ["0".into(), "0".into()],
            origin: ["0 m".into(), "0 m".into(), "0 m".into()],
            rotation: "0".into(),
            translation: ["0 m".into(), "0 m".into(), "0 m".into()],
            move_rotation: "0".into(),
            check: [
                "Cota".into(),
                "0".into(),
                "0".into(),
                "0".into(),
                "0".into(),
                "1 m".into(),
            ],
            threshold: "128".into(),
            min_length: "20".into(),
            vectorization: None,
            material: None,
            section: None,
            columns: String::new(),
            beams: String::new(),
            slabs: String::new(),
            height: "3 m".into(),
            base_offset: "0 m".into(),
            thickness: "12 cm".into(),
            accept_differences: false,
            preview: None,
            message: String::new(),
        }
    }
}

fn length(text: &str) -> Result<LengthValue, String> {
    prumo_domain::layout::parse_length(text.trim())
        .map(LengthValue::metres)
        .map_err(|e| e.to_string())
}

fn indices(text: &str) -> Result<Vec<usize>, String> {
    text.split([',', ';', ' '])
        .filter(|x| !x.trim().is_empty())
        .map(|x| {
            x.trim()
                .trim_start_matches('e')
                .parse::<usize>()
                .map_err(|_| format!("Índice de entidade inválido: {x}."))
        })
        .collect()
}

fn submit(project: &Project, command: ReferenceEdit, actions: &mut Vec<UiAction>) {
    actions.push(UiAction::command(Command::EditModel {
        expected_revision: project.revision,
        edit: ModelEdit::EditReferences { command },
    }));
}

fn status(check: &references::CheckResult) -> &'static str {
    match check.status {
        CheckStatus::Agrees => "confere",
        CheckStatus::Diverges => "DIVERGE",
        CheckStatus::ScaleUnknown => "sem escala",
    }
}

impl ReferencePanel {
    fn calibration(&self) -> Result<CalibrationInput, String> {
        let count = if self.use_second { 2 } else { 1 };
        let mut distances = Vec::new();
        for (k, d) in self.distances.iter().take(count).enumerate() {
            let label = |e: String| format!("Distância {}: {e}", k + 1);
            distances.push(DistanceInput::Points {
                a: [number(&d[0]).map_err(label)?, number(&d[1]).map_err(label)?],
                b: [number(&d[2]).map_err(label)?, number(&d[3]).map_err(label)?],
                length: length(&d[4]).map_err(label)?,
            });
        }
        Ok(CalibrationInput {
            mode: self.mode,
            distances,
        })
    }

    fn conversion(&self) -> Result<ConversionInput, String> {
        let material = self
            .material
            .ok_or("Escolha o material antes de converter.")?;
        let section = self.section.ok_or("Escolha a seção antes de converter.")?;
        let mut items = Vec::new();
        for (k, entity) in indices(&self.columns)?.into_iter().enumerate() {
            items.push(ConversionItem::Column {
                name: format!("P{}", k + 1),
                entity,
                section_id: section,
                base_offset: length(&self.base_offset)?,
                height: length(&self.height)?,
            });
        }
        for (k, group) in self
            .beams
            .split('|')
            .filter(|x| !x.trim().is_empty())
            .enumerate()
        {
            items.push(ConversionItem::Beam {
                name: format!("V{}", k + 1),
                entities: indices(group)?,
                section_id: section,
                elevation_offset: LengthValue::metres(0.0),
            });
        }
        for (k, entity) in indices(&self.slabs)?.into_iter().enumerate() {
            items.push(ConversionItem::Slab {
                name: format!("L{}", k + 1),
                entity,
                thickness: length(&self.thickness)?,
                elevation_offset: LengthValue::metres(0.0),
            });
        }
        if items.is_empty() {
            return Err("Selecione ao menos um contorno ou traço para converter.".into());
        }
        Ok(ConversionInput {
            material_id: material,
            items,
            accept_dimensional_differences: self.accept_differences,
        })
    }

    fn import_form(&mut self, ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
        ui.strong("Importar referência (DXF ASCII, PDF, PNG ou JPEG, até 1 MiB)");
        text_field(ui, "Arquivo de referência no computador", &mut self.path);
        text_field(ui, "Nome da referência", &mut self.name);
        egui::ComboBox::from_label("Unidade do DXF sem $INSUNITS")
            .selected_text(
                self.unit
                    .map_or("Não informar (escolher depois)", |u| u.symbol()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.unit, None, "Não informar (escolher depois)");
                for unit in DrawingUnit::ALL {
                    ui.selectable_value(
                        &mut self.unit,
                        Some(unit),
                        format!("Unidade {}", unit.symbol()),
                    );
                }
            });
        text_field(
            ui,
            "Escala da folha PDF 1:N (opcional)",
            &mut self.paper_scale,
        );
        if ui.button("Importar referência").clicked() {
            let scale = if self.paper_scale.trim().is_empty() {
                Ok(None)
            } else {
                number(&self.paper_scale).map(Some)
            };
            match scale {
                Ok(scale) if !self.path.trim().is_empty() => {
                    actions.push(UiAction::ImportReference(Box::new(
                        ReferenceImportRequest {
                            id: Uuid::new_v4(),
                            path: self.path.trim().into(),
                            name: self.name.clone(),
                            unit: self.unit,
                            paper_scale_denominator: scale,
                        },
                    )));
                    self.message.clear();
                }
                Ok(_) => self.message = "Informe o arquivo de referência.".into(),
                Err(e) => self.message = e,
            }
        }
    }

    fn sketch(ui: &mut egui::Ui, inspection: &ReferenceInspection) {
        let size = egui::vec2(ui.available_width().min(520.0), 260.0);
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 2.0, egui::Color32::from_gray(250));
        let visible: Vec<_> = inspection.entities.iter().filter(|e| e.visible).collect();
        let points: Vec<[f64; 2]> = visible
            .iter()
            .flat_map(|e| e.primitive.key_points())
            .collect();
        if points.is_empty() {
            return;
        }
        let (mut min, mut max) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in &points {
            for k in 0..2 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        let span = (max[0] - min[0]).max(max[1] - min[1]).max(1e-9);
        let scale = f64::from((rect.width().min(rect.height()) - 16.0).max(1.0)) / span;
        let at = |p: [f64; 2]| {
            egui::pos2(
                rect.left() + 8.0 + ((p[0] - min[0]) * scale) as f32,
                rect.bottom() - 8.0 - ((p[1] - min[1]) * scale) as f32,
            )
        };
        let stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(40, 70, 140));
        for entity in visible {
            let mut key = entity.primitive.key_points();
            if matches!(
                entity.primitive,
                references::Primitive::Polyline { closed: true, .. }
                    | references::Primitive::Image { .. }
            ) && let Some(first) = key.first().copied()
            {
                key.push(first);
            }
            for pair in key.windows(2) {
                painter.line_segment([at(pair[0]), at(pair[1])], stroke);
            }
            if let references::Primitive::Circle { center, radius } = entity.primitive {
                painter.circle_stroke(at(center), (radius * scale) as f32, stroke);
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Referências CAD, PDF e imagem", |ui| {
            ui.label("Referências servem de base para modelar. Não entram no modelo analítico nem viram peças aprovadas; a escala é conferida por cotas e o original é preservado com SHA-256.");
            self.import_form(ui, actions);
            let list = references::overview(project).unwrap_or_default();
            let items: Vec<_> = list.iter().map(|r| (r.reference_id, format!("{} ({:?})", r.name, r.format))).collect();
            ui.separator();
            choose(ui, "Referência selecionada", &mut self.selected, &items, "Selecione");
            let Some(id) = self.selected else {
                if !self.message.is_empty() { ui.colored_label(egui::Color32::from_rgb(255, 145, 145), &self.message); }
                return;
            };
            let inspection = match references::inspect(project, id) {
                Ok(x) => x,
                Err(error) => { ui.label(error.to_string()); return; }
            };
            ui.label(format!("Estado: referência, não calculável. Original {} ({} bytes, SHA-256 {}).", inspection.original.file_name, inspection.original.byte_len, &inspection.original.sha256[..16]));
            ui.label(match inspection.metres_per_unit {
                Some([x, y]) if x == y => format!("Escala: {x:.6e} m por unidade do desenho ({:?}).", inspection.scale).chars().take(160).collect(),
                Some([x, y]) => format!("Escala afim: X {x:.6e} m e Y {y:.6e} m por unidade do desenho."),
                None => "Escala desconhecida: escolha a unidade, declare a escala da folha ou calibre.".into(),
            });
            for warning in &inspection.warnings {
                ui.label(format!("Aviso: {warning}"));
            }
            Self::sketch(ui, &inspection);
            ui.strong("Camadas");
            for layer in &inspection.layers {
                let mut visible = layer.visible;
                let origin = if layer.source_frozen { " (congelada no original)" } else if layer.source_off { " (desligada no original)" } else { "" };
                if ui.checkbox(&mut visible, format!("Camada {} visível, {} entidades{origin}", layer.name, layer.entities)).changed() {
                    submit(project, ReferenceEdit::SetLayerVisibility { reference_id: id, layer: layer.name.clone(), visible }, actions);
                }
            }
            if matches!(inspection.native, references::NativeUnits::Missing { .. }) {
                egui::ComboBox::from_label("Unidade escolhida para o desenho")
                    .selected_text(self.chosen_unit.symbol())
                    .show_ui(ui, |ui| {
                        for unit in DrawingUnit::ALL {
                            ui.selectable_value(&mut self.chosen_unit, unit, format!("Escolher {}", unit.symbol()));
                        }
                    });
                if ui.button("Definir unidade do desenho").clicked() {
                    submit(project, ReferenceEdit::SetUnit { reference_id: id, unit: self.chosen_unit }, actions);
                }
            }
            ui.separator();
            ui.strong("Calibrar por distâncias conhecidas ou cota");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.mode, CalibrationMode::Uniform, "Escala uniforme");
                ui.radio_value(&mut self.mode, CalibrationMode::Affine, "Escala afim (X e Y)");
            });
            ui.checkbox(&mut self.use_second, "Usar segunda distância");
            for k in 0..2 {
                if k == 1 && !self.use_second { break; }
                let d = &mut self.distances[k];
                for (i, label) in ["A x", "A y", "B x", "B y"].iter().enumerate() {
                    text_field(ui, &format!("Distância {} {label}", k + 1), &mut d[i]);
                }
                text_field(ui, &format!("Distância {} real (com unidade)", k + 1), &mut d[4]);
            }
            ui.horizontal(|ui| {
                if ui.button("Conferir calibração").clicked() {
                    match self.calibration().and_then(|c| references::calibration_preview(project, id, &c).map_err(|e| e.to_string())) {
                        Ok(p) => {
                            let mut text = format!("Escala X {:.6e} e Y {:.6e} m/unidade.", p.report.scale_x_m_per_unit, p.report.scale_y_m_per_unit);
                            if let Some(a) = p.report.anisotropy { text.push_str(&format!(" Desvio entre direções {:.2} %.", a * 100.0)); }
                            for w in &p.report.warnings { text.push(' '); text.push_str(w); }
                            self.message = text;
                        }
                        Err(e) => self.message = e,
                    }
                }
                if ui.button("Aplicar calibração").clicked() {
                    match self.calibration() {
                        Ok(calibration) => submit(project, ReferenceEdit::Calibrate { reference_id: id, calibration }, actions),
                        Err(e) => self.message = e,
                    }
                }
            });
            ui.separator();
            ui.strong("Posicionar ou mover (o desenho original não é alterado)");
            text_field(ui, "Âncora x no desenho", &mut self.anchor[0]);
            text_field(ui, "Âncora y no desenho", &mut self.anchor[1]);
            for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                text_field(ui, &format!("Origem {axis} no projeto"), &mut self.origin[i]);
            }
            text_field(ui, "Rotação da referência (graus)", &mut self.rotation);
            if ui.button("Posicionar referência").clicked() {
                let input = (|| -> Result<PlacementInput, String> {
                    Ok(PlacementInput {
                        anchor: [number(&self.anchor[0])?, number(&self.anchor[1])?],
                        origin: PointInput { values: [length(&self.origin[0])?.value, length(&self.origin[1])?.value, length(&self.origin[2])?.value], unit: LengthUnit::Metre },
                        rotation_degrees: number(&self.rotation)?,
                    })
                })();
                match input {
                    Ok(placement) => submit(project, ReferenceEdit::Place { reference_id: id, placement }, actions),
                    Err(e) => self.message = e,
                }
            }
            for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                text_field(ui, &format!("Deslocamento {axis}"), &mut self.translation[i]);
            }
            text_field(ui, "Giro adicional (graus)", &mut self.move_rotation);
            if ui.button("Mover referência").clicked() {
                let input = (|| -> Result<(PointInput, f64), String> {
                    Ok((PointInput { values: [length(&self.translation[0])?.value, length(&self.translation[1])?.value, length(&self.translation[2])?.value], unit: LengthUnit::Metre }, number(&self.move_rotation)?))
                })();
                match input {
                    Ok((translation, rotation_degrees)) => submit(project, ReferenceEdit::Move { reference_id: id, translation, rotation_degrees }, actions),
                    Err(e) => self.message = e,
                }
            }
            for event in &inspection.history {
                let o = event.placement.origin_m.as_array();
                ui.label(format!("Revisão {} {} por {}: âncora ({}; {}) em ({:.4}; {:.4}; {:.4}) m, giro {:.4}°", event.revision, event.operation, event.actor, event.placement.anchor[0], event.placement.anchor[1], o[0], o[1], o[2], event.placement.rotation_degrees));
            }
            ui.separator();
            ui.strong("Conferência de cotas");
            for (i, label) in ["Nome da cota", "Cota A x", "Cota A y", "Cota B x", "Cota B y", "Cota real (com unidade)"].iter().enumerate() {
                text_field(ui, label, &mut self.check[i]);
            }
            if ui.button("Acrescentar conferência").clicked() {
                let check = (|| -> Result<DimensionCheck, String> {
                    Ok(DimensionCheck { name: self.check[0].clone(), a: [number(&self.check[1])?, number(&self.check[2])?], b: [number(&self.check[3])?, number(&self.check[4])?], length: length(&self.check[5])? })
                })();
                match check {
                    Ok(check) => {
                        let mut checks = references::state(project).ok().and_then(|s| s.references.into_iter().find(|r| r.id == id)).map(|r| r.checks).unwrap_or_default();
                        checks.retain(|c| c.name != check.name);
                        checks.push(check);
                        submit(project, ReferenceEdit::SetChecks { reference_id: id, checks }, actions);
                    }
                    Err(e) => self.message = e,
                }
            }
            for check in &inspection.checks {
                ui.label(format!("{} [{}]: {}", check.name, status(check), check.message));
            }
            ui.separator();
            ui.strong("Vetorização assistida (proposta a conferir)");
            text_field(ui, "Limiar de cinza (0 a 255)", &mut self.threshold);
            text_field(ui, "Comprimento mínimo (px)", &mut self.min_length);
            if ui.button("Propor vetorização").clicked() {
                let options = number(&self.threshold).and_then(|t| number(&self.min_length).map(|m| VectorizeOptions { threshold: t.clamp(0.0, 255.0) as u8, min_length_px: m.max(0.0) as u32, ..Default::default() }));
                match options.and_then(|o| references::vectorize(project, id, o).map_err(|e| e.to_string())) {
                    Ok(report) => self.vectorization = Some(report),
                    Err(e) => self.message = e,
                }
            }
            if let Some(report) = &self.vectorization {
                ui.label(format!("{} proposta(s); nada foi aplicado.", report.proposals.len()));
                for (k, p) in report.proposals.iter().enumerate().take(50) {
                    ui.label(format!("Proposta {}: {:?} de ({:.1}; {:.1}) a ({:.1}; {:.1}), confiança {:.3}, diferença {:.2} px{}", k + 1, p.direction, p.a[0], p.a[1], p.b[0], p.b[1], p.confidence, p.geometric_difference_px, p.length_m.map(|l| format!(", {l:.3} m")).unwrap_or_default()));
                }
                if !report.proposals.is_empty() && ui.button("Aceitar propostas como traços").clicked() {
                    let traces = report.proposals.iter().map(|p| TraceInput { a: p.a, b: p.b, confidence: p.confidence, geometric_difference_px: p.geometric_difference_px }).collect();
                    submit(project, ReferenceEdit::AcceptTraces { reference_id: id, traces }, actions);
                    self.vectorization = None;
                }
            }
            ui.separator();
            ui.strong("Entidades (índice, camada, tipo)");
            egui::ScrollArea::vertical().id_salt("reference-entities").max_height(160.0).show(ui, |ui| {
                for entity in inspection.entities.iter().take(300) {
                    let world = entity.world_m.as_ref().and_then(|w| w.first()).map(|p| format!(" em ({:.3}; {:.3}) m", p[0], p[1])).unwrap_or_default();
                    ui.label(format!("e{} {} {}{}{}", entity.index, entity.layer, entity.kind, world, if entity.visible { "" } else { " (oculta)" }));
                }
            });
            ui.separator();
            ui.strong("Converter traços selecionados em peças editáveis");
            let materials: Vec<_> = project.model.materials.iter().map(|m| (m.id, m.name.clone())).collect();
            let sections: Vec<_> = catalogue::project_catalogue(project).map(|c| c.entries.iter().filter_map(|(id, v)| v.last().filter(|e| matches!(e.entry.payload, CatalogPayload::Section { .. })).map(|e| (*id, e.entry.name.clone()))).collect()).unwrap_or_default();
            choose(ui, "Material das peças convertidas", &mut self.material, &materials, "Selecione");
            choose(ui, "Seção das peças convertidas", &mut self.section, &sections, "Selecione");
            text_field(ui, "Pilares: índices dos contornos", &mut self.columns);
            text_field(ui, "Vigas: índices (pares separados por |)", &mut self.beams);
            text_field(ui, "Lajes: índices dos contornos", &mut self.slabs);
            text_field(ui, "Altura dos pilares", &mut self.height);
            text_field(ui, "Base dos pilares em relação à referência", &mut self.base_offset);
            text_field(ui, "Espessura das lajes", &mut self.thickness);
            ui.checkbox(&mut self.accept_differences, "Aceitar diferenças dimensionais");
            if ui.button("Prévia da conversão").clicked() {
                match self.conversion().and_then(|input| references::conversion_preview(project, id, &input).map(|p| (input, p)).map_err(|e| e.to_string())) {
                    Ok(preview) => { self.preview = Some(preview); self.message.clear(); }
                    Err(e) => { self.preview = None; self.message = e; }
                }
            }
            if let Some((input, preview)) = &self.preview {
                ui.label(format!("Prévia: {} peça(s), material {}, resultado modelado e não calculado.", preview.items.len(), preview.material_name));
                for item in &preview.items {
                    let mut line = format!("Prévia {} {}", item.kind, item.name);
                    if let Some(l) = item.length_m { line.push_str(&format!(", comprimento {l:.4} m")); }
                    if let Some(a) = item.area_m2 { line.push_str(&format!(", área {a:.4} m²")); }
                    for c in &item.checks { line.push_str(&format!("; {} desenhado {:.4} m, seção {:.4} m ({:.2} %{})", c.quantity, c.drawn_m, c.section_m, c.relative_difference * 100.0, if c.within_limit { "" } else { ", DIVERGE" })); }
                    ui.label(line);
                }
                for w in &preview.warnings { ui.label(format!("Atenção: {w}")); }
                if ui.button("Converter após prévia").clicked() {
                    submit(project, ReferenceEdit::Convert { id: Uuid::new_v4(), reference_id: id, conversion: input.clone(), preview_sha256: preview.preview_sha256.clone() }, actions);
                    self.preview = None;
                }
            }
            for conversion in &inspection.conversions {
                ui.label(format!("Conversão na revisão {} por {}: {} peça(s), original SHA-256 {}", conversion.revision, conversion.actor, conversion.items.len(), &conversion.reference_sha256[..16]));
            }
            if ui.button("Retirar referência").clicked() {
                submit(project, ReferenceEdit::Remove { reference_id: id }, actions);
                self.selected = None;
            }
            if !self.message.is_empty() { ui.colored_label(egui::Color32::from_rgb(255, 145, 145), &self.message); }
        });
    }
}
