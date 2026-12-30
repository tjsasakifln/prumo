//! Painel "Resultados" (PRU-040): a consulta de `prumo.results.explore` em
//! controles. O painel só mostra o que o serviço devolveu; toda troca de
//! seleção apaga a vista anterior antes de pedir a nova.
use crate::UiAction;
use egui::{Color32, Pos2, RichText, Stroke, Vec2};
use serde_json::{Value, json};

pub const COMPONENTS: [(&str, &str); 12] = [
    ("n", "N"),
    ("vy", "Vy"),
    ("vz", "Vz"),
    ("t", "T"),
    ("my", "My"),
    ("mz", "Mz"),
    ("shell_nx", "casca nx"),
    ("shell_ny", "casca ny"),
    ("shell_nxy", "casca nxy"),
    ("shell_mx", "casca mx"),
    ("shell_my", "casca my"),
    ("shell_mxy", "casca mxy"),
];
const MATERIALS: [(&str, &str); 4] = [
    ("concrete", "concreto"),
    ("steel", "aço"),
    ("timber", "madeira"),
    ("generic", "genérico"),
];
pub const STATES: [(&str, &str); 7] = [
    ("satisfies", "calculado e atende"),
    ("does_not_satisfy", "calculado e não atende"),
    ("not_calculated", "não calculado"),
    ("incomplete_data", "dados incompletos"),
    ("out_of_domain", "fora do domínio"),
    ("not_converged", "não convergiu"),
    ("not_applicable", "não aplicável com justificativa"),
];

pub fn state_text(state: &Value) -> &'static str {
    STATES
        .iter()
        .find(|(k, _)| state == k)
        .map_or("estado desconhecido", |(_, t)| t)
}
pub fn state_color(state: &Value) -> Color32 {
    match state.as_str() {
        Some("satisfies") => Color32::LIGHT_GREEN,
        Some("does_not_satisfy" | "not_converged") => Color32::LIGHT_RED,
        Some("not_applicable") => Color32::GRAY,
        _ => Color32::YELLOW,
    }
}

/// Seleção atual; vira o pedido do serviço em [`ResultsPanel::query`].
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub source: Value,
    pub component: &'static str,
    pub material: Option<&'static str>,
    pub extreme: Option<&'static str>,
    pub check_state: Option<&'static str>,
    pub cut_member: String,
    pub cut_x: String,
    pub scale: String,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            source: json!({"combination":{}}),
            component: "my",
            material: None,
            extreme: None,
            check_state: None,
            cut_member: String::new(),
            cut_x: String::new(),
            scale: String::new(),
        }
    }
}

#[derive(Default)]
pub struct ResultsPanel {
    /// `ResultsView` em JSON, da seleção mostrada.
    pub view: Option<Value>,
    pub selection: Selection,
    pub message: String,
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}
fn point(value: &Value) -> [f64; 3] {
    [0, 1, 2].map(|k| value[k].as_f64().unwrap_or(0.0))
}

impl ResultsPanel {
    /// Pedido de `prumo.results.explore` para a seleção.
    pub fn query(&self) -> Result<Value, String> {
        let s = &self.selection;
        let mut q = json!({"source":s.source,"component":s.component});
        for (name, value) in [
            ("material", s.material),
            ("extreme", s.extreme),
            ("check_state", s.check_state),
        ] {
            if let Some(v) = value {
                q[name] = json!(v);
            }
        }
        let read = |t: &str, what: &str| {
            t.trim()
                .replace(',', ".")
                .parse::<f64>()
                .map_err(|_| format!("{what} inválida."))
        };
        if !s.cut_member.trim().is_empty() {
            q["cut"] =
                json!({"member_id":s.cut_member.trim(),"x_m":read(&s.cut_x, "Posição do corte")?});
        }
        if !s.scale.trim().is_empty() {
            q["deformation_scale"] = json!(read(&s.scale, "Escala gráfica")?);
        }
        Ok(q)
    }

    /// Troca a seleção: a vista e a legenda anteriores somem já.
    pub fn choose(&mut self, selection: Selection, actions: &mut Vec<UiAction>) {
        self.selection = selection;
        self.view = None;
        self.message.clear();
        match self.query() {
            Ok(q) => actions.push(UiAction::ExploreResults(q)),
            Err(e) => self.message = e,
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, actions: &mut Vec<UiAction>) {
        ui.collapsing("Resultados", |ui| {
            let mut next = self.selection.clone();
            let mut asked = false;
            let option = |ui: &mut egui::Ui,
                          id: &str,
                          label: &str,
                          value: &mut Option<&'static str>,
                          all: &[(&'static str, &'static str)]| {
                egui::ComboBox::from_id_salt(id)
                    .selected_text(
                        value
                            .and_then(|v| all.iter().find(|(k, _)| *k == v))
                            .map_or(label, |(_, t)| t),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(value, None, label);
                        for (k, t) in all {
                            ui.selectable_value(value, Some(k), *t);
                        }
                    });
            };
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("resultado-componente")
                    .selected_text(
                        COMPONENTS
                            .iter()
                            .find(|(k, _)| *k == next.component)
                            .map_or("", |(_, t)| t),
                    )
                    .show_ui(ui, |ui| {
                        for (k, t) in COMPONENTS {
                            ui.selectable_value(&mut next.component, k, t);
                        }
                    });
                option(
                    ui,
                    "resultado-material",
                    "todos os materiais",
                    &mut next.material,
                    &MATERIALS,
                );
                option(
                    ui,
                    "resultado-extremo",
                    "sem busca de extremo",
                    &mut next.extreme,
                    &[("maximum", "máximo"), ("minimum", "mínimo")],
                );
                option(
                    ui,
                    "resultado-estado",
                    "todos os estados",
                    &mut next.check_state,
                    &STATES,
                );
            });
            ui.horizontal_wrapped(|ui| {
                for (label, value) in [
                    ("Barra do corte:", &mut next.cut_member),
                    ("Posição (m):", &mut next.cut_x),
                    ("Escala da deformada:", &mut next.scale),
                ] {
                    let l = ui.label(label);
                    asked |= ui
                        .add(egui::TextEdit::singleline(value).desired_width(110.0))
                        .labelled_by(l.id)
                        .lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Mostrar combinações").clicked() {
                    next.source = json!({"combination":{}});
                    asked = true;
                }
                if ui.button("Mostrar etapas").clicked() {
                    next.source = json!({"stage":{"index":0}});
                    asked = true;
                }
            });
            if let Some(view) = &self.view {
                egui::ComboBox::from_id_salt("resultado-origem")
                    .selected_text(text(&view["source_label"]))
                    .width(320.0)
                    .show_ui(ui, |ui| {
                        for c in items(&view["choices"]).take(2_000) {
                            if ui
                                .selectable_label(c["source"] == view["source"], text(&c["label"]))
                                .clicked()
                            {
                                next.source = c["source"].clone();
                                next.extreme = None;
                                asked = true;
                            }
                        }
                    });
            }
            // Texto digitado só vale com Enter ou botão; o resto vale na hora.
            let typed = |s: &Selection| {
                let mut s = s.clone();
                s.cut_member.clear();
                s.cut_x.clear();
                s.scale.clear();
                s
            };
            if asked || typed(&next) != typed(&self.selection) {
                self.choose(next, actions);
            } else {
                self.selection = next;
            }
            if !self.message.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, &self.message);
            }
            if let Some(view) = &self.view {
                show_view(ui, view);
            }
        });
    }
}

/// Projeção isométrica simples, com z para cima.
fn project(p: [f64; 3]) -> [f64; 2] {
    let (s, c) = (30.0_f64.to_radians().sin(), 30.0_f64.to_radians().cos());
    [(p[0] - p[1]) * c, p[2] + (p[0] + p[1]) * s]
}

fn band(value: f64, legend: &Value) -> Color32 {
    let (a, b) = (number(&legend["minimum"]), number(&legend["maximum"]));
    let t = if b > a {
        ((value - a) / (b - a)).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let n = items(&legend["levels"]).count().saturating_sub(1).max(1) as f64;
    let t = ((t * n).floor() / (n - 1.0).max(1.0)).min(1.0) as f32;
    Color32::from_rgb(
        (60.0 + 180.0 * t) as u8,
        (120.0 + 60.0 * (1.0 - (2.0 * t - 1.0).abs())) as u8,
        (240.0 - 180.0 * t) as u8,
    )
}

fn draw(ui: &mut egui::Ui, view: &Value) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().clamp(200.0, 700.0), 260.0),
        egui::Sense::hover(),
    );
    let mut all = Vec::new();
    for d in items(&view["diagrams"]) {
        all.extend(items(&d["points"]).map(|p| project(point(&p["position_m"]))));
    }
    for d in items(&view["deformed"]["members"]) {
        all.extend(items(&d["drawn_m"]).map(|p| project(point(p))));
    }
    all.extend(items(&view["shell_values"]).map(|s| project(point(&s["position_m"]))));
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in &all {
        for k in 0..2 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    if all.is_empty() {
        return;
    }
    let size = (high[0] - low[0]).max(high[1] - low[1]).max(1.0e-6);
    let scale = 0.8
        * (f64::from(rect.width()) / (high[0] - low[0]).max(1.0e-6 * size))
            .min(f64::from(rect.height()) / (high[1] - low[1]).max(1.0e-6 * size));
    let at = |p: [f64; 2]| {
        Pos2::new(
            rect.center().x + ((p[0] - (low[0] + high[0]) / 2.0) * scale) as f32,
            rect.center().y - ((p[1] - (low[1] + high[1]) / 2.0) * scale) as f32,
        )
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let legend = &view["legend"];
    let peak = number(&legend["minimum"])
        .abs()
        .max(number(&legend["maximum"]).abs());
    let height = if peak > 0.0 { 0.12 * size / peak } else { 0.0 };
    for d in items(&view["diagrams"]) {
        let axis = point(&d["axis"]);
        let points: Vec<_> = items(&d["points"])
            .map(|p| {
                let (b, v) = (point(&p["position_m"]), number(&p["value"]));
                let tip = [0, 1, 2].map(|k| b[k] + axis[k] * v * height);
                (at(project(b)), at(project(tip)), v)
            })
            .collect();
        for w in points.windows(2) {
            let color = band((w[0].2 + w[1].2) / 2.0, legend);
            painter.line_segment([w[0].0, w[1].0], Stroke::new(3.0, color));
            painter.line_segment([w[0].1, w[1].1], Stroke::new(1.0, color));
            painter.line_segment([w[0].0, w[0].1], Stroke::new(0.5, color));
        }
    }
    for s in items(&view["shell_values"]) {
        painter.circle_filled(
            at(project(point(&s["position_m"]))),
            4.0,
            band(number(&s["value"]), legend),
        );
    }
    for d in items(&view["deformed"]["members"]) {
        let points: Vec<_> = items(&d["drawn_m"])
            .map(|p| at(project(point(p))))
            .collect();
        for w in points.windows(2) {
            painter.line_segment([w[0], w[1]], Stroke::new(1.0, Color32::LIGHT_YELLOW));
        }
    }
}

fn vector(value: &Value) -> String {
    items(value)
        .map(|v| format!("{:.4e}", number(v)))
        .collect::<Vec<_>>()
        .join("; ")
}

fn show_view(ui: &mut egui::Ui, view: &Value) {
    let e = &view["evidence"];
    if e["current"] == true {
        ui.colored_label(
            Color32::LIGHT_GREEN,
            format!("Resultado atual, da revisão {}.", e["calculated_revision"]),
        );
    } else {
        ui.colored_label(
            Color32::YELLOW,
            format!(
                "Resultado desatualizado: calculado na revisão {}; o projeto está na {}.",
                e["calculated_revision"], view["project_revision"]
            ),
        );
    }
    ui.label(text(&view["source_label"]));
    let legend = &view["legend"];
    if legend.is_object() {
        ui.label(format!(
            "{}: de {:.4e} a {:.4e} {} | {}",
            text(&legend["label"]),
            number(&legend["minimum"]),
            number(&legend["maximum"]),
            text(&legend["unit"]),
            text(&legend["source"]),
        ));
        ui.horizontal_wrapped(|ui| {
            for l in items(&legend["levels"]) {
                ui.label(
                    RichText::new(format!("■ {:.3e}", number(l))).color(band(number(l), legend)),
                );
            }
        });
    } else {
        ui.label("Nenhum valor desta componente na seleção.");
    }
    draw(ui, view);
    ui.small(text(&view["deformed"]["caption"]));
    for x in items(&view["explanations"]).take(60) {
        ui.label(text(&x["text"])).on_hover_text(format!(
            "Objeto {} | revisão {} | resultado {}",
            text(&x["object_id"]),
            x["revision"],
            text(&x["result_sha256"])
        ));
    }
    ui.collapsing("Reações", |ui| {
        for r in items(&view["reactions"]) {
            ui.small(format!(
                "Nó {}: força ({}) N, momento ({}) N·m",
                text(&r["node"]),
                vector(&r["force_n"]),
                vector(&r["moment_nm"])
            ));
        }
    });
    for reason in items(&view["emission"]["reasons"]) {
        ui.colored_label(Color32::YELLOW, text(reason));
    }
}
