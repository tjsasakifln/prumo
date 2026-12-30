//! Interpretation of the IFC entities of the declared input profile.
use super::step::{self, Instance, Record, StepFile, StepLimits, Value};
use super::*;
use nalgebra::{Matrix3, Vector3};
use std::collections::BTreeMap;

const UNIT_TOLERANCE: f64 = 1e-9;

/// Rigid frame: world = origin + rotation * local.
#[derive(Clone, Copy, Debug)]
struct Frame {
    origin: Vector3<f64>,
    rotation: Matrix3<f64>,
}
impl Frame {
    const IDENTITY: Frame = Frame {
        origin: Vector3::new(0.0, 0.0, 0.0),
        rotation: Matrix3::new(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0),
    };
    fn then(self, local: Frame) -> Frame {
        Frame {
            origin: self.origin + self.rotation * local.origin,
            rotation: self.rotation * local.rotation,
        }
    }
    fn inverse(self) -> Frame {
        let rotation = self.rotation.transpose();
        Frame {
            origin: -(rotation * self.origin),
            rotation,
        }
    }
    fn point(&self, local: Vector3<f64>) -> Vector3<f64> {
        self.origin + self.rotation * local
    }
    fn is_identity(&self) -> bool {
        self.origin.norm() < 1e-12 && (self.rotation - Matrix3::identity()).norm() < 1e-12
    }
}

fn point3(v: Vector3<f64>) -> Result<Point3, String> {
    Point3::try_from([v.x, v.y, v.z]).map_err(|_| "coordenada fora do domínio de 1e9 m".into())
}

fn array(v: Vector3<f64>) -> [f64; 3] {
    [v.x, v.y, v.z].map(|x| if x == 0.0 { 0.0 } else { x })
}

fn entity_error(id: u64, record: &Record, reason: impl Into<String>) -> IfcError {
    IfcError::Entity {
        id,
        entity: record.name.clone(),
        reason: reason.into(),
    }
}

struct Reader<'a> {
    file: &'a StepFile,
    factor: f64,
    placements: BTreeMap<u64, Result<Frame, String>>,
    warnings: Vec<String>,
}

type Local<T> = Result<T, String>;

impl Reader<'_> {
    fn record(&self, id: u64) -> Local<&Record> {
        self.file
            .simple(id)
            .ok_or_else(|| format!("#{id} é entidade complexa ou inexistente"))
    }
    fn reference(&self, value: &Value, expected: &[&str]) -> Local<Option<(u64, &Record)>> {
        match value {
            Value::Null | Value::Derived => Ok(None),
            Value::Reference(id) => {
                let record = self.record(*id)?;
                if expected.is_empty() || expected.contains(&record.name.as_str()) {
                    Ok(Some((*id, record)))
                } else {
                    Err(format!(
                        "#{id} é {}, esperado {}",
                        record.name,
                        expected.join(" ou ")
                    ))
                }
            }
            _ => Err("atributo deveria ser referência".into()),
        }
    }
    fn length(&self, value: &Value, what: &str) -> Local<f64> {
        let raw = value
            .number()
            .ok_or_else(|| format!("{what} ausente ou não numérico"))?;
        let metres = raw * self.factor;
        if !metres.is_finite() || metres.abs() > crate::MAX_COORDINATE_M {
            return Err(format!("{what} fora do domínio"));
        }
        Ok(metres)
    }
    fn positive(&self, value: &Value, what: &str) -> Local<f64> {
        let metres = self.length(value, what)?;
        if metres <= 0.0 {
            return Err(format!("{what} deve ser positivo"));
        }
        Ok(metres)
    }
    fn cartesian(&self, value: &Value) -> Local<Vector3<f64>> {
        let Some((id, record)) = self.reference(value, &["IFCCARTESIANPOINT"])? else {
            return Err("ponto ausente".into());
        };
        let coordinates = record.attr(0).list();
        if !(2..=3).contains(&coordinates.len()) {
            return Err(format!("#{id}: ponto deve ter 2 ou 3 coordenadas"));
        }
        let mut v = Vector3::zeros();
        for (index, coordinate) in coordinates.iter().enumerate() {
            v[index] = self.length(coordinate, &format!("coordenada de #{id}"))?;
        }
        Ok(v)
    }
    fn direction(&self, value: &Value, default: Vector3<f64>) -> Local<Vector3<f64>> {
        let Some((id, record)) = self.reference(value, &["IFCDIRECTION"])? else {
            return Ok(default);
        };
        let ratios = record.attr(0).list();
        if !(2..=3).contains(&ratios.len()) {
            return Err(format!("#{id}: direção deve ter 2 ou 3 componentes"));
        }
        let mut v = Vector3::zeros();
        for (index, ratio) in ratios.iter().enumerate() {
            v[index] = ratio
                .number()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("#{id}: componente não numérico"))?;
        }
        let norm = v.norm();
        if !norm.is_finite() || norm <= 1e-12 {
            return Err(format!("#{id}: direção nula"));
        }
        Ok(v / norm)
    }
    fn axes(&self, z: Vector3<f64>, x_hint: Vector3<f64>, id: u64) -> Local<Matrix3<f64>> {
        let x = x_hint - z * x_hint.dot(&z);
        if x.norm() < 1e-9 {
            return Err(format!("#{id}: eixos paralelos"));
        }
        let x = x.normalize();
        let y = z.cross(&x);
        Ok(Matrix3::from_columns(&[x, y, z]))
    }
    fn axis2_3d(&self, value: &Value) -> Local<Frame> {
        let Some((id, record)) = self.reference(value, &["IFCAXIS2PLACEMENT3D"])? else {
            return Ok(Frame::IDENTITY);
        };
        let origin = self.cartesian(record.attr(0))?;
        let z = self.direction(record.attr(1), Vector3::z())?;
        let x = self.direction(record.attr(2), Vector3::x())?;
        Ok(Frame {
            origin,
            rotation: self.axes(z, x, id)?,
        })
    }
    /// 2D placement as a frame in the XY plane.
    fn axis2_2d(&self, value: &Value) -> Local<Frame> {
        let Some((id, record)) = self.reference(value, &["IFCAXIS2PLACEMENT2D"])? else {
            return Ok(Frame::IDENTITY);
        };
        let origin = self.cartesian(record.attr(0))?;
        let x = self.direction(record.attr(1), Vector3::x())?;
        if origin.z.abs() > 0.0 || x.z.abs() > 0.0 {
            return Err(format!("#{id}: posicionamento 2D com componente z"));
        }
        Ok(Frame {
            origin,
            rotation: self.axes(Vector3::z(), x, id)?,
        })
    }
    fn placement(&mut self, id: u64, depth: usize) -> Local<Frame> {
        if let Some(cached) = self.placements.get(&id) {
            return cached.clone();
        }
        let result = self.placement_inner(id, depth);
        self.placements.insert(id, result.clone());
        result
    }
    fn placement_inner(&mut self, id: u64, depth: usize) -> Local<Frame> {
        if depth > 64 {
            return Err("cadeia de posicionamentos acima de 64 níveis".into());
        }
        let record = self.record(id)?.clone();
        match record.name.as_str() {
            "IFCLOCALPLACEMENT" => {
                let parent = match record.attr(0) {
                    Value::Reference(parent) => self.placement(*parent, depth + 1)?,
                    Value::Null => Frame::IDENTITY,
                    _ => return Err(format!("#{id}: PlacementRelTo inválido")),
                };
                let local = match record.attr(1) {
                    Value::Reference(rel) if self.record(*rel)?.name == "IFCAXIS2PLACEMENT2D" => {
                        self.axis2_2d(record.attr(1))?
                    }
                    other => self.axis2_3d(other)?,
                };
                Ok(parent.then(local))
            }
            other => Err(format!(
                "posicionamento {other} (#{id}) não interpretado neste perfil"
            )),
        }
    }
    fn transform_operator(&self, value: &Value) -> Local<Frame> {
        let Some((id, record)) =
            self.reference(value, &["IFCCARTESIANTRANSFORMATIONOPERATOR3D"])?
        else {
            return Err("transformação de IfcMappedItem ausente ou não suportada".into());
        };
        if let Some(scale) = record.attr(3).number()
            && (scale - 1.0).abs() > UNIT_TOLERANCE
        {
            return Err(format!(
                "#{id}: transformação com escala {scale} não suportada"
            ));
        }
        let origin = self.cartesian(record.attr(2))?;
        let x = self.direction(record.attr(0), Vector3::x())?;
        let z = self.direction(record.attr(4), Vector3::z())?;
        Ok(Frame {
            origin,
            rotation: self.axes(z, x, id)?,
        })
    }
}

fn header_text(file: &StepFile, name: &str, index: usize) -> String {
    file.header(name)
        .and_then(|r| r.attr(index).text())
        .unwrap_or_default()
        .to_owned()
}

fn schema(file: &StepFile) -> Result<(IfcSchema, String), IfcError> {
    let declared = file
        .header("FILE_SCHEMA")
        .map(|r| r.attr(0).list())
        .unwrap_or_default();
    let names: Vec<_> = declared.iter().filter_map(Value::text).collect();
    let [name] = names.as_slice() else {
        return Err(IfcError::UnsupportedSchema(if names.is_empty() {
            "FILE_SCHEMA ausente ou vazio".into()
        } else {
            names.join(", ")
        }));
    };
    let upper = name.to_ascii_uppercase();
    let schema = if upper.starts_with("IFC2X3") {
        IfcSchema::Ifc2x3
    } else if upper == "IFC4" || upper.starts_with("IFC4_") {
        IfcSchema::Ifc4
    } else if upper.starts_with("IFC4X3") {
        IfcSchema::Ifc4x3
    } else {
        return Err(IfcError::UnsupportedSchema((*name).to_owned()));
    };
    Ok((schema, (*name).to_owned()))
}

const SI_PREFIXES: [(&str, f64, &str); 16] = [
    ("EXA", 1e18, "exa"),
    ("PETA", 1e15, "peta"),
    ("TERA", 1e12, "tera"),
    ("GIGA", 1e9, "giga"),
    ("MEGA", 1e6, "mega"),
    ("KILO", 1e3, "quilo"),
    ("HECTO", 1e2, "hecto"),
    ("DECA", 1e1, "deca"),
    ("DECI", 1e-1, "deci"),
    ("CENTI", 1e-2, "centi"),
    ("MILLI", 1e-3, "mili"),
    ("MICRO", 1e-6, "micro"),
    ("NANO", 1e-9, "nano"),
    ("PICO", 1e-12, "pico"),
    ("FEMTO", 1e-15, "femto"),
    ("ATTO", 1e-18, "ato"),
];

fn si_length(id: u64, record: &Record) -> Result<(f64, String), IfcError> {
    if record.attr(3).enumeration() != Some("METRE") {
        return Err(IfcError::Unit(format!(
            "#{id}: unidade SI de comprimento diferente de METRE"
        )));
    }
    match record.attr(2) {
        Value::Null => Ok((1.0, "metro".into())),
        Value::Enumeration(prefix) => SI_PREFIXES
            .iter()
            .find(|(name, _, _)| name == prefix)
            .map(|(_, factor, label)| (*factor, format!("{label}metro")))
            .ok_or_else(|| IfcError::Unit(format!("#{id}: prefixo {prefix} desconhecido"))),
        _ => Err(IfcError::Unit(format!("#{id}: prefixo inválido"))),
    }
}

fn length_unit(file: &StepFile, project: &Record) -> Result<LengthUnitInfo, IfcError> {
    let Value::Reference(assignment) = project.attr(8) else {
        return Err(IfcError::Unit(
            "IfcProject sem UnitsInContext; não há unidade padrão implícita".into(),
        ));
    };
    let assignment = file
        .simple(*assignment)
        .filter(|r| r.name == "IFCUNITASSIGNMENT")
        .ok_or_else(|| IfcError::Unit("UnitsInContext não é IfcUnitAssignment".into()))?;
    let mut found = Vec::new();
    for unit in assignment.attr(0).list() {
        let Some(id) = unit.reference() else { continue };
        let Some(record) = file.simple(id) else {
            continue;
        };
        if record.attr(1).enumeration() != Some("LENGTHUNIT") {
            continue;
        }
        match record.name.as_str() {
            "IFCSIUNIT" => {
                let (factor, name) = si_length(id, record)?;
                found.push(LengthUnitInfo {
                    name,
                    metres_per_unit: factor,
                    step_id: id,
                });
            }
            "IFCCONVERSIONBASEDUNIT" => {
                let name = record.attr(2).text().unwrap_or("").to_lowercase();
                let measure = record
                    .attr(3)
                    .reference()
                    .and_then(|m| file.simple(m))
                    .filter(|m| m.name == "IFCMEASUREWITHUNIT")
                    .ok_or_else(|| IfcError::Unit(format!("#{id}: fator de conversão ausente")))?;
                let value = measure
                    .attr(0)
                    .number()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or_else(|| IfcError::Unit(format!("#{id}: fator não positivo")))?;
                let base_id = measure
                    .attr(1)
                    .reference()
                    .ok_or_else(|| IfcError::Unit(format!("#{id}: unidade base ausente")))?;
                let base = file
                    .simple(base_id)
                    .filter(|b| b.name == "IFCSIUNIT")
                    .ok_or_else(|| IfcError::Unit(format!("#{id}: unidade base não SI")))?;
                let (base_factor, _) = si_length(base_id, base)?;
                found.push(LengthUnitInfo {
                    name: if name.is_empty() {
                        "unidade convertida".into()
                    } else {
                        name
                    },
                    metres_per_unit: value * base_factor,
                    step_id: id,
                });
            }
            other => {
                return Err(IfcError::Unit(format!(
                    "#{id}: {other} para comprimento não suportado"
                )));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(IfcError::Unit(
            "nenhuma unidade de comprimento declarada em IfcUnitAssignment".into(),
        )),
        _ => Err(IfcError::Unit("unidade de comprimento ambígua".into())),
    }
}

/// Entities outside IfcRoot whose first four attributes can all be texts or
/// absent, exactly like those of an IfcRoot without OwnerHistory (IFC4 on).
const TEXT_LED_WITHOUT_ROOT: &[&str] = &[
    "IFCPERSON",
    "IFCORGANIZATION",
    "IFCPROJECTEDCRS",
    "IFCGEOGRAPHICCRS",
    "IFCCLASSIFICATION",
    "IFCCLASSIFICATIONREFERENCE",
    "IFCDOCUMENTREFERENCE",
    "IFCDOCUMENTINFORMATION",
    "IFCLIBRARYREFERENCE",
    "IFCLIBRARYINFORMATION",
    "IFCEXTERNALLYDEFINEDHATCHSTYLE",
    "IFCEXTERNALLYDEFINEDSURFACESTYLE",
    "IFCEXTERNALLYDEFINEDTEXTFONT",
    "IFCAPPROVAL",
    "IFCREGULARTIMESERIES",
    "IFCIRREGULARTIMESERIES",
];

/// Whether the record is an IfcRoot, decided by the attributes that every
/// IfcRoot has: GlobalId, OwnerHistory, Name, Description. The length of the
/// first text alone is not enough: material, property and person names with 22
/// characters are common in real files. A record with an owner history, or of a
/// product type known to this reader, is rooted even when its GlobalId is
/// malformed, so the file is refused instead of losing the element in silence.
fn is_rooted(file: &StepFile, record: &Record) -> bool {
    let text_or_absent = |index| matches!(record.attr(index), Value::Text(_) | Value::Null);
    if record.params.len() < 4
        || !text_or_absent(2)
        || !text_or_absent(3)
        || TEXT_LED_WITHOUT_ROOT.contains(&record.name.as_str())
    {
        return false;
    }
    match record.attr(1) {
        Value::Reference(owner) => file
            .simple(*owner)
            .is_some_and(|owner| owner.name == "IFCOWNERHISTORY"),
        Value::Null => {
            category(&record.name).1
                || matches!(record.attr(0), Value::Text(text) if text.len() == 22)
        }
        _ => false,
    }
}

/// Rooted entities consumed as definitions instead of reference elements.
fn is_definition(name: &str) -> bool {
    name == "IFCPROJECT"
        || name == "IFCPROJECTLIBRARY"
        || name.starts_with("IFCREL")
        || name.starts_with("IFCPROPERTYSET")
        || name.ends_with("PROPERTYTEMPLATE")
        || name == "IFCELEMENTQUANTITY"
        || name.ends_with("TYPE")
        || name == "IFCDOORSTYLE"
        || name == "IFCWINDOWSTYLE"
        || name == "IFCPERMEABLECOVERINGPROPERTIES"
        || name == "IFCDOORLININGPROPERTIES"
        || name == "IFCDOORPANELPROPERTIES"
        || name == "IFCWINDOWLININGPROPERTIES"
        || name == "IFCWINDOWPANELPROPERTIES"
}

fn category(name: &str) -> (ElementCategory, bool) {
    use ElementCategory::*;
    let known = match name {
        "IFCCOLUMN" | "IFCCOLUMNSTANDARDCASE" => Column,
        "IFCBEAM" | "IFCBEAMSTANDARDCASE" => Beam,
        "IFCMEMBER" | "IFCMEMBERSTANDARDCASE" => Member,
        "IFCSLAB" | "IFCSLABSTANDARDCASE" | "IFCSLABELEMENTEDCASE" => Slab,
        "IFCWALL" | "IFCWALLSTANDARDCASE" | "IFCWALLELEMENTEDCASE" => Wall,
        "IFCPLATE" | "IFCPLATESTANDARDCASE" => Plate,
        "IFCFOOTING" | "IFCPILE" | "IFCDEEPFOUNDATION" | "IFCCAISSONFOUNDATION" => Foundation,
        "IFCSTRUCTURALCURVEMEMBER" | "IFCSTRUCTURALCURVEMEMBERVARYING" => StructuralCurveMember,
        "IFCSTRUCTURALPOINTCONNECTION" => StructuralPointConnection,
        "IFCOPENINGELEMENT" | "IFCOPENINGSTANDARDCASE" | "IFCVOIDINGFEATURE" => Opening,
        "IFCSITE"
        | "IFCBUILDING"
        | "IFCBUILDINGSTOREY"
        | "IFCSPACE"
        | "IFCZONE"
        | "IFCFACILITY"
        | "IFCFACILITYPART"
        | "IFCEXTERNALSPATIALELEMENT"
        | "IFCSPATIALZONE" => Spatial,
        "IFCDOOR"
        | "IFCDOORSTANDARDCASE"
        | "IFCWINDOW"
        | "IFCWINDOWSTANDARDCASE"
        | "IFCSTAIR"
        | "IFCSTAIRFLIGHT"
        | "IFCRAMP"
        | "IFCRAMPFLIGHT"
        | "IFCROOF"
        | "IFCRAILING"
        | "IFCCOVERING"
        | "IFCCURTAINWALL"
        | "IFCFURNISHINGELEMENT"
        | "IFCFURNITURE"
        | "IFCBUILDINGELEMENTPROXY"
        | "IFCCHIMNEY"
        | "IFCSHADINGDEVICE"
        | "IFCVIRTUALELEMENT"
        | "IFCANNOTATION"
        | "IFCGRID"
        | "IFCREINFORCINGBAR"
        | "IFCREINFORCINGMESH"
        | "IFCTENDON"
        | "IFCTENDONANCHOR"
        | "IFCELEMENTASSEMBLY"
        | "IFCBUILDINGELEMENTPART"
        | "IFCDISCRETEACCESSORY"
        | "IFCMECHANICALFASTENER"
        | "IFCFASTENER"
        | "IFCSYSTEMFURNITUREELEMENT"
        | "IFCGEOGRAPHICELEMENT"
        | "IFCTRANSPORTELEMENT"
        | "IFCBEARING"
        | "IFCCOURSE"
        | "IFCEARTHWORKSFILL"
        | "IFCKERB"
        | "IFCPAVEMENT"
        | "IFCALIGNMENT"
        | "IFCGROUP"
        | "IFCBUILTELEMENT" => Architectural,
        _ => {
            if name.starts_with("IFCSTRUCTURAL") {
                StructuralOther
            } else if name.starts_with("IFCFLOW")
                || name.starts_with("IFCDISTRIBUTION")
                || name.starts_with("IFCPIPE")
                || name.starts_with("IFCDUCT")
                || name.starts_with("IFCCABLE")
                || matches!(
                    name,
                    "IFCENERGYCONVERSIONDEVICE"
                        | "IFCSANITARYTERMINAL"
                        | "IFCLIGHTFIXTURE"
                        | "IFCLAMP"
                        | "IFCOUTLET"
                        | "IFCELECTRICAPPLIANCE"
                        | "IFCSWITCHINGDEVICE"
                        | "IFCPROTECTIVEDEVICE"
                        | "IFCVALVE"
                        | "IFCPUMP"
                        | "IFCFAN"
                        | "IFCFIRESUPPRESSIONTERMINAL"
                        | "IFCAIRTERMINAL"
                        | "IFCWASTETERMINAL"
                        | "IFCTANK"
                        | "IFCBOILER"
                        | "IFCCHILLER"
                        | "IFCUNITARYEQUIPMENT"
                        | "IFCJUNCTIONBOX"
                        | "IFCELECTRICDISTRIBUTIONBOARD"
                        | "IFCSOLARDEVICE"
                        | "IFCTRANSFORMER"
                        | "IFCSYSTEM"
                        | "IFCBUILDINGSYSTEM"
                        | "IFCCOMMUNICATIONSAPPLIANCE"
                        | "IFCSENSOR"
                        | "IFCALARM"
                        | "IFCCONTROLLER"
                        | "IFCACTUATOR"
                        | "IFCFLOWINSTRUMENT"
                )
            {
                Installation
            } else {
                return (Unknown, false);
            }
        }
    };
    (known, true)
}

fn loss_reason(name: &str) -> &'static str {
    if name.starts_with("IFCSTYLE")
        || name.starts_with("IFCSURFACESTYLE")
        || name.starts_with("IFCPRESENTATION")
        || name.starts_with("IFCCOLOUR")
        || name.starts_with("IFCCURVESTYLE")
        || name.starts_with("IFCFILLAREASTYLE")
        || name.starts_with("IFCTEXTSTYLE")
        || name == "IFCDRAUGHTINGPREDEFINEDCOLOUR"
    {
        "apresentação visual (cores, estilos, camadas) não importada"
    } else if matches!(
        name,
        "IFCOWNERHISTORY"
            | "IFCPERSON"
            | "IFCORGANIZATION"
            | "IFCPERSONANDORGANIZATION"
            | "IFCAPPLICATION"
            | "IFCACTORROLE"
            | "IFCPOSTALADDRESS"
            | "IFCTELECOMADDRESS"
    ) {
        "autoria e histórico do arquivo de origem não importados"
    } else if matches!(
        name,
        "IFCFACETEDBREP"
            | "IFCCLOSEDSHELL"
            | "IFCOPENSHELL"
            | "IFCFACE"
            | "IFCFACEBOUND"
            | "IFCFACEOUTERBOUND"
            | "IFCPOLYLOOP"
            | "IFCTRIANGULATEDFACESET"
            | "IFCPOLYGONALFACESET"
            | "IFCINDEXEDPOLYGONALFACE"
            | "IFCINDEXEDPOLYGONALFACEWITHVOIDS"
            | "IFCCARTESIANPOINTLIST3D"
            | "IFCSHELLBASEDSURFACEMODEL"
            | "IFCFACEBASEDSURFACEMODEL"
            | "IFCCONNECTEDFACESET"
            | "IFCADVANCEDBREP"
    ) {
        "geometria por faces ou tesselação não interpretada"
    } else if matches!(
        name,
        "IFCHALFSPACESOLID" | "IFCPOLYGONALBOUNDEDHALFSPACE" | "IFCBOXEDHALFSPACE" | "IFCPLANE"
    ) {
        "recortes por semiespaço não aplicados à geometria"
    } else if name == "IFCRELCONNECTSSTRUCTURALMEMBER" || name == "IFCRELCONNECTSSTRUCTURALACTIVITY"
    {
        "ligações e ações analíticas IFC não convertidas em vínculos ou cargas"
    } else if name.starts_with("IFCREL") {
        "relação IFC não interpretada neste perfil"
    } else if name.starts_with("IFCQUANTITY") || name == "IFCELEMENTQUANTITY" {
        "quantidades declaradas não importadas"
    } else if name.ends_with("TYPE") || name.ends_with("STYLE") {
        "tipo IFC sem interpretação além de propriedades e material"
    } else if name.starts_with("IFCPROPERTY") || name.starts_with("IFCCOMPLEXPROPERTY") {
        "propriedade de tipo não interpretado (somente valores simples são importados)"
    } else if name.starts_with("IFCDERIVEDUNIT")
        || name == "IFCMONETARYUNIT"
        || name == "IFCDIMENSIONALEXPONENTS"
    {
        "unidades não de comprimento não aplicadas; valores de propriedades mantidos como no arquivo"
    } else if name.starts_with("IFCSTRUCTURALLOAD") || name.starts_with("IFCSTRUCTURALACTION") {
        "cargas analíticas IFC não importadas"
    } else {
        "entidade sem interpretação neste perfil de importação"
    }
}

const INTERPRETED: &[&str] = &[
    "IFCPROJECT",
    "IFCUNITASSIGNMENT",
    "IFCSIUNIT",
    "IFCCONVERSIONBASEDUNIT",
    "IFCMEASUREWITHUNIT",
    "IFCGEOMETRICREPRESENTATIONCONTEXT",
    "IFCGEOMETRICREPRESENTATIONSUBCONTEXT",
    "IFCLOCALPLACEMENT",
    "IFCAXIS2PLACEMENT3D",
    "IFCAXIS2PLACEMENT2D",
    "IFCCARTESIANPOINT",
    "IFCDIRECTION",
    "IFCPRODUCTDEFINITIONSHAPE",
    "IFCSHAPEREPRESENTATION",
    "IFCTOPOLOGYREPRESENTATION",
    "IFCEXTRUDEDAREASOLID",
    "IFCRECTANGLEPROFILEDEF",
    "IFCCIRCLEPROFILEDEF",
    "IFCISHAPEPROFILEDEF",
    "IFCARBITRARYCLOSEDPROFILEDEF",
    "IFCPOLYLINE",
    "IFCINDEXEDPOLYCURVE",
    "IFCCARTESIANPOINTLIST2D",
    "IFCMAPPEDITEM",
    "IFCREPRESENTATIONMAP",
    "IFCCARTESIANTRANSFORMATIONOPERATOR3D",
    "IFCBOOLEANCLIPPINGRESULT",
    "IFCBOOLEANRESULT",
    "IFCVERTEXPOINT",
    "IFCEDGE",
    "IFCRELCONTAINEDINSPATIALSTRUCTURE",
    "IFCRELAGGREGATES",
    "IFCRELNESTS",
    "IFCRELASSOCIATESMATERIAL",
    "IFCRELDEFINESBYPROPERTIES",
    "IFCRELDEFINESBYTYPE",
    "IFCRELVOIDSELEMENT",
    "IFCPROPERTYSET",
    "IFCPROPERTYSINGLEVALUE",
    "IFCMATERIAL",
    "IFCMATERIALLAYER",
    "IFCMATERIALLAYERSET",
    "IFCMATERIALLAYERSETUSAGE",
    "IFCMATERIALPROFILE",
    "IFCMATERIALPROFILESET",
    "IFCMATERIALPROFILESETUSAGE",
    "IFCMATERIALLIST",
    "IFCMATERIALCONSTITUENT",
    "IFCMATERIALCONSTITUENTSET",
    "IFCMAPCONVERSION",
    "IFCPROJECTEDCRS",
];

/// Parses with default limits; the error is a localizable domain error.
pub fn parse_source(content: &str) -> Result<InterpretedFile, DomainError> {
    interpret(content, StepLimits::default()).map_err(Into::into)
}

fn guid_of(id: u64, record: &Record) -> Result<IfcGuid, IfcError> {
    let text = record
        .attr(0)
        .text()
        .ok_or_else(|| entity_error(id, record, "GlobalId ausente"))?;
    IfcGuid::try_from(text.to_owned())
        .map_err(|_| entity_error(id, record, format!("GlobalId '{text}' inválido")))
}

fn opt_text(value: &Value) -> Option<String> {
    value
        .text()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(1024).collect())
}

fn dms(value: &Value) -> Option<f64> {
    let parts: Vec<f64> = value.list().iter().filter_map(Value::number).collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let scale = [1.0, 60.0, 3600.0, 3_600_000_000.0];
    let mut total = 0.0;
    for (part, divisor) in parts.iter().zip(scale) {
        total += part / divisor;
    }
    total.is_finite().then_some(total)
}

pub fn interpret(content: &str, limits: StepLimits) -> Result<InterpretedFile, IfcError> {
    let file = step::parse(content, limits)?;
    let (schema, declared_schema) = schema(&file)?;
    let header = IfcHeader {
        declared_schema: declared_schema.clone(),
        file_name: header_text(&file, "FILE_NAME", 0),
        time_stamp: header_text(&file, "FILE_NAME", 1),
        preprocessor_version: header_text(&file, "FILE_NAME", 4),
        originating_system: header_text(&file, "FILE_NAME", 5),
        description: file
            .header("FILE_DESCRIPTION")
            .map(|r| {
                r.attr(0)
                    .list()
                    .iter()
                    .filter_map(Value::text)
                    .map(|t| t.chars().take(256).collect())
                    .take(16)
                    .collect()
            })
            .unwrap_or_default(),
    };
    let mut by_name: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    let mut complex = 0usize;
    for (id, instance) in &file.instances {
        match instance {
            Instance::Simple(record) => by_name.entry(record.name.as_str()).or_default().push(*id),
            Instance::Complex(_) => complex += 1,
        }
    }
    let projects = by_name.get("IFCPROJECT").cloned().unwrap_or_default();
    let [project_id] = projects.as_slice() else {
        return Err(IfcError::Entity {
            id: projects.first().copied().unwrap_or(0),
            entity: "IFCPROJECT".into(),
            reason: format!(
                "o arquivo deve ter exatamente um IfcProject (tem {})",
                projects.len()
            ),
        });
    };
    let project = file.simple(*project_id).expect("listed as simple");
    let project_guid = guid_of(*project_id, project)?;
    let unit = length_unit(&file, project)?;
    let mut reader = Reader {
        file: &file,
        factor: unit.metres_per_unit,
        placements: BTreeMap::new(),
        warnings: Vec::new(),
    };
    let mut warnings = Vec::new();

    // Representation contexts: coordinates are taken from the placement chain.
    for id in by_name
        .get("IFCGEOMETRICREPRESENTATIONCONTEXT")
        .into_iter()
        .flatten()
    {
        let record = file.simple(*id).expect("simple");
        // 2D contexts use IfcAxis2Placement2D and fail here; nothing to apply then.
        if let Ok(frame) = reader.axis2_3d(record.attr(4))
            && !frame.is_identity()
        {
            warnings.push(format!(
                "Contexto #{id}: sistema de coordenadas global diferente da identidade; não aplicado (coordenadas seguem a cadeia de IfcLocalPlacement)."
            ));
        }
        if let Value::Reference(_) = record.attr(5)
            && let Ok(north) = reader.direction(record.attr(5), Vector3::y())
            && (north - Vector3::y()).norm() > 1e-9
        {
            warnings.push(format!(
                "Contexto #{id}: norte verdadeiro ({:.6}; {:.6}) registrado como aviso; não altera coordenadas.",
                north.x, north.y
            ));
        }
    }

    // Georeference.
    let mut georeference = Vec::new();
    for id in by_name.get("IFCMAPCONVERSION").into_iter().flatten() {
        let record = file.simple(*id).expect("simple");
        if schema == IfcSchema::Ifc2x3 {
            warnings.push(format!(
                "IfcMapConversion #{id} não pertence ao IFC2X3 declarado; ignorada."
            ));
            continue;
        }
        let crs = record
            .attr(1)
            .reference()
            .and_then(|c| file.simple(c))
            .filter(|c| c.name == "IFCPROJECTEDCRS")
            .ok_or_else(|| entity_error(*id, record, "TargetCRS não é IfcProjectedCRS"))?;
        let (map_factor, map_unit) = match crs
            .attr(6)
            .reference()
            .and_then(|u| file.simple(u).map(|r| (u, r)))
        {
            Some((uid, u)) if u.name == "IFCSIUNIT" => {
                let (factor, name) = si_length(uid, u)?;
                (factor, name)
            }
            Some((uid, _)) => {
                return Err(entity_error(
                    *id,
                    record,
                    format!("MapUnit #{uid} não suportado"),
                ));
            }
            None => (
                unit.metres_per_unit,
                format!("{} (MapUnit ausente: unidade do projeto)", unit.name),
            ),
        };
        let number = |index: usize, what: &str| -> Result<f64, IfcError> {
            record
                .attr(index)
                .number()
                .filter(|v| v.is_finite())
                .ok_or_else(|| entity_error(*id, record, format!("{what} ausente")))
        };
        let abscissa = record.attr(5).number().unwrap_or(1.0);
        let ordinate = record.attr(6).number().unwrap_or(0.0);
        if !(abscissa.is_finite() && ordinate.is_finite()) || abscissa.hypot(ordinate) < 1e-12 {
            return Err(entity_error(*id, record, "eixo X do mapa nulo"));
        }
        georeference.push(IfcGeoreference::MapConversion {
            crs_name: crs.attr(0).text().unwrap_or("").to_owned(),
            geodetic_datum: opt_text(crs.attr(2)),
            vertical_datum: opt_text(crs.attr(3)),
            map_projection: opt_text(crs.attr(4)),
            map_zone: opt_text(crs.attr(5)),
            eastings_m: number(2, "Eastings")? * map_factor,
            northings_m: number(3, "Northings")? * map_factor,
            orthogonal_height_m: number(4, "OrthogonalHeight")? * map_factor,
            x_axis_abscissa: abscissa,
            x_axis_ordinate: ordinate,
            scale: record.attr(7).number().unwrap_or(1.0),
            map_unit,
        });
    }

    // Relationships.
    let mut container: BTreeMap<u64, u64> = BTreeMap::new();
    let mut parent: BTreeMap<u64, u64> = BTreeMap::new();
    let mut materials: BTreeMap<u64, u64> = BTreeMap::new();
    let mut psets: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut types: BTreeMap<u64, u64> = BTreeMap::new();
    let mut voids: BTreeMap<u64, usize> = BTreeMap::new();
    // Opening → element it voids: an opening has no spatial container of its own.
    let mut void_host: BTreeMap<u64, u64> = BTreeMap::new();
    let related = |record: &Record, index: usize| -> Vec<u64> {
        let value = record.attr(index);
        match value {
            Value::Reference(id) => vec![*id],
            _ => value.list().iter().filter_map(Value::reference).collect(),
        }
    };
    for (name, map_index) in [
        ("IFCRELCONTAINEDINSPATIALSTRUCTURE", 0),
        ("IFCRELAGGREGATES", 1),
        ("IFCRELNESTS", 1),
        ("IFCRELASSOCIATESMATERIAL", 2),
        ("IFCRELDEFINESBYPROPERTIES", 3),
        ("IFCRELDEFINESBYTYPE", 4),
        ("IFCRELVOIDSELEMENT", 5),
    ] {
        for id in by_name.get(name).into_iter().flatten() {
            let record = file.simple(*id).expect("simple");
            match map_index {
                0 => {
                    let Some(structure) = record.attr(5).reference() else {
                        return Err(entity_error(*id, record, "RelatingStructure ausente"));
                    };
                    for element in related(record, 4) {
                        container.insert(element, structure);
                    }
                }
                1 => {
                    let Some(whole) = record.attr(4).reference() else {
                        return Err(entity_error(*id, record, "RelatingObject ausente"));
                    };
                    for part in related(record, 5) {
                        parent.insert(part, whole);
                    }
                }
                2 => {
                    let Some(material) = record.attr(5).reference() else {
                        return Err(entity_error(*id, record, "RelatingMaterial ausente"));
                    };
                    for object in related(record, 4) {
                        materials.insert(object, material);
                    }
                }
                3 => {
                    for definition in related(record, 5) {
                        for object in related(record, 4) {
                            psets.entry(object).or_default().push(definition);
                        }
                    }
                }
                4 => {
                    let Some(kind) = record.attr(5).reference() else {
                        return Err(entity_error(*id, record, "RelatingType ausente"));
                    };
                    for object in related(record, 4) {
                        types.insert(object, kind);
                    }
                }
                _ => {
                    if let Some(host) = record.attr(4).reference() {
                        *voids.entry(host).or_default() += 1;
                        if let Some(opening) = record.attr(5).reference() {
                            void_host.insert(opening, host);
                        }
                    }
                }
            }
        }
    }

    // Rooted entities: storeys, elements and their GUIDs.
    let mut guids: BTreeMap<u64, IfcGuid> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (id, instance) in &file.instances {
        let Instance::Simple(record) = instance else {
            continue;
        };
        if !is_rooted(&file, record) {
            continue;
        }
        let guid = guid_of(*id, record)?;
        if !is_definition(&record.name) && !seen.insert(guid.clone()) {
            return Err(IfcError::DuplicateGuid(guid.as_str().to_owned()));
        }
        guids.insert(*id, guid);
    }
    let mut storeys = Vec::new();
    for id in by_name.get("IFCBUILDINGSTOREY").into_iter().flatten() {
        let record = file.simple(*id).expect("simple");
        let elevation = match record.attr(9) {
            Value::Null => None,
            value => Some(
                reader
                    .length(value, "Elevation")
                    .map_err(|reason| entity_error(*id, record, reason))?,
            ),
        };
        let placement_z_m = record
            .attr(5)
            .reference()
            .and_then(|p| reader.placement(p, 0).ok())
            .map(|f| f.origin.z);
        storeys.push(IfcStorey {
            guid: guids
                .get(id)
                .cloned()
                .ok_or_else(|| entity_error(*id, record, "GlobalId ausente"))?,
            name: opt_text(record.attr(2)).unwrap_or_else(|| format!("Pavimento #{id}")),
            elevation_m: elevation,
            placement_z_m,
        });
    }
    for id in by_name.get("IFCSITE").into_iter().flatten() {
        let record = file.simple(*id).expect("simple");
        let latitude = dms(record.attr(9));
        let longitude = dms(record.attr(10));
        let elevation = record.attr(11).number().map(|e| e * unit.metres_per_unit);
        if latitude.is_some() || longitude.is_some() || elevation.is_some() {
            georeference.push(IfcGeoreference::SiteReference {
                site_guid: guids
                    .get(id)
                    .cloned()
                    .ok_or_else(|| entity_error(*id, record, "GlobalId ausente"))?,
                latitude_degrees: latitude,
                longitude_degrees: longitude,
                elevation_m: elevation,
            });
        }
    }

    let mut loss_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut elements = Vec::new();
    let mut property_losses: BTreeMap<String, usize> = BTreeMap::new();
    for (id, guid) in &guids {
        let record = file.simple(*id).expect("rooted is simple");
        if is_definition(&record.name) {
            continue;
        }
        let (category, recognized) = category(&record.name);
        let mut missing = Vec::new();
        let is_product = matches!(record.attr(5), Value::Reference(p) if file.simple(*p).is_some_and(|r| r.name.ends_with("PLACEMENT")))
            || matches!(record.attr(6), Value::Reference(p) if file.simple(*p).is_some_and(|r| r.name == "IFCPRODUCTDEFINITIONSHAPE"));
        let mut placement_m = None;
        let mut frame = None;
        if is_product {
            match record.attr(5) {
                Value::Reference(p) => match reader.placement(*p, 0) {
                    Ok(f) => match point3(f.origin) {
                        Ok(p) => {
                            placement_m = Some(p);
                            frame = Some(f);
                        }
                        Err(reason) => missing.push(format!("posicionamento: {reason}")),
                    },
                    Err(reason) => missing.push(format!("posicionamento: {reason}")),
                },
                _ => missing.push("posicionamento ausente (ObjectPlacement)".into()),
            }
        }
        let geometry = if is_product {
            match (record.attr(6), frame) {
                (Value::Reference(shape), Some(frame)) => {
                    match representation(&reader, *shape, frame, category) {
                        Ok(Some(geometry)) => Some(geometry),
                        Ok(None) => {
                            missing.push(
                                "representação sem geometria interpretável neste perfil".into(),
                            );
                            None
                        }
                        Err(reason) => {
                            missing.push(format!("geometria: {reason}"));
                            None
                        }
                    }
                }
                (Value::Reference(_), None) => {
                    missing.push("geometria não posicionada (posicionamento não resolvido)".into());
                    None
                }
                _ => {
                    if !matches!(category, ElementCategory::Spatial) {
                        missing.push("sem representação geométrica".into());
                    }
                    None
                }
            }
        } else {
            None
        };
        let has_tag = is_product
            && !matches!(
                category,
                ElementCategory::Spatial
                    | ElementCategory::StructuralCurveMember
                    | ElementCategory::StructuralPointConnection
                    | ElementCategory::StructuralOther
            );
        // Storey through containment, then through decomposition parents.
        let mut storey_guid = None;
        let mut cursor = Some(*id);
        for _ in 0..16 {
            let Some(current) = cursor else { break };
            if let Some(structure) = container.get(&current).copied() {
                let mut probe = Some(structure);
                for _ in 0..16 {
                    let Some(p) = probe else { break };
                    if file
                        .simple(p)
                        .is_some_and(|r| r.name == "IFCBUILDINGSTOREY")
                    {
                        storey_guid = guids.get(&p).cloned();
                        break;
                    }
                    probe = parent.get(&p).copied();
                }
                break;
            }
            if record.name == "IFCSPACE"
                && let Some(p) = parent.get(&current)
                && file
                    .simple(*p)
                    .is_some_and(|r| r.name == "IFCBUILDINGSTOREY")
            {
                storey_guid = guids.get(p).cloned();
                break;
            }
            cursor = parent
                .get(&current)
                .or_else(|| void_host.get(&current))
                .copied();
        }
        let type_id = types.get(id).copied();
        let mut material = None;
        let material_source = materials
            .get(id)
            .copied()
            .map(|m| (m, false))
            .or_else(|| type_id.and_then(|t| materials.get(&t).copied().map(|m| (m, true))));
        if let Some((material_id, inherited)) = material_source {
            match material_of(&reader, material_id) {
                Ok(m) => {
                    if inherited {
                        missing.push("material herdado do tipo (IfcRelDefinesByType)".into());
                    }
                    material = Some(m);
                }
                Err(reason) => missing.push(format!("material: {reason}")),
            }
        } else if !matches!(
            category,
            ElementCategory::Spatial | ElementCategory::Opening
        ) && is_product
        {
            missing.push("sem material associado".into());
        }
        let mut properties: BTreeMap<String, BTreeMap<String, IfcProperty>> = BTreeMap::new();
        let mut definitions: Vec<(u64, &str)> = psets
            .get(id)
            .into_iter()
            .flatten()
            .map(|p| (*p, ""))
            .collect();
        if let Some(type_record) = type_id.and_then(|t| file.simple(t)) {
            for p in type_record
                .attr(5)
                .list()
                .iter()
                .filter_map(Value::reference)
            {
                definitions.push((p, "Tipo: "));
            }
        }
        let mut count = 0;
        for (definition, prefix) in definitions {
            let Some(set) = file.simple(definition) else {
                continue;
            };
            if set.name != "IFCPROPERTYSET" {
                *property_losses.entry(set.name.clone()).or_default() += 1;
                continue;
            }
            let set_name = format!(
                "{prefix}{}",
                opt_text(set.attr(2)).unwrap_or_else(|| format!("#{definition}"))
            );
            for property in set.attr(4).list().iter().filter_map(Value::reference) {
                let Some(property) = file.simple(property) else {
                    continue;
                };
                if property.name != "IFCPROPERTYSINGLEVALUE" {
                    *property_losses.entry(property.name.clone()).or_default() += 1;
                    continue;
                }
                let Some(name) = opt_text(property.attr(0)) else {
                    continue;
                };
                let Some(value) = property_value(property.attr(2)) else {
                    *property_losses
                        .entry("IFCPROPERTYSINGLEVALUE sem valor".into())
                        .or_default() += 1;
                    continue;
                };
                count += 1;
                if count > MAX_PROPERTIES_PER_ELEMENT {
                    continue;
                }
                properties
                    .entry(set_name.clone())
                    .or_default()
                    .insert(name, value);
            }
        }
        if count > MAX_PROPERTIES_PER_ELEMENT {
            missing.push(format!(
                "{} propriedade(s) além do limite de {MAX_PROPERTIES_PER_ELEMENT} não importadas",
                count - MAX_PROPERTIES_PER_ELEMENT
            ));
        }
        if let Some(n) = voids.get(id) {
            missing.push(format!(
                "{n} abertura(s) declarada(s) não subtraída(s) da geometria"
            ));
        }
        if !recognized {
            missing.push(format!(
                "tipo {} desconhecido por este leitor; mantido como referência identificada",
                record.name
            ));
        }
        let predefined = match record.params.last() {
            Some(Value::Enumeration(value)) if value != "NOTDEFINED" && record.params.len() > 8 => {
                Some(value.clone())
            }
            _ => None,
        };
        let mut element = ReferenceElement {
            guid: guid.clone(),
            ifc_type: record.name.clone(),
            category,
            recognized,
            step_id: *id,
            name: opt_text(record.attr(2)),
            object_type: opt_text(record.attr(4)),
            tag: if has_tag {
                opt_text(record.attr(7))
            } else {
                None
            },
            predefined_type: predefined,
            container_guid: container.get(id).and_then(|c| guids.get(c)).cloned(),
            storey_guid,
            parent_guid: parent.get(id).and_then(|p| guids.get(p)).cloned(),
            type_guid: type_id.and_then(|t| guids.get(&t)).cloned(),
            material,
            properties,
            placement_m,
            geometry,
            missing,
            content_sha256: String::new(),
        };
        element.content_sha256 = element_digest(&element)?;
        elements.push(element);
        if elements.len() > MAX_REFERENCE_ELEMENTS {
            return Err(IfcError::ResourceLimit(format!(
                "mais de {MAX_REFERENCE_ELEMENTS} elementos de referência"
            )));
        }
    }
    for (id, instance) in &file.instances {
        let Instance::Simple(record) = instance else {
            continue;
        };
        if INTERPRETED.contains(&record.name.as_str())
            || (guids.contains_key(id) && !is_definition(&record.name))
        {
            continue;
        }
        *loss_counts.entry(record.name.clone()).or_default() += 1;
    }
    let mut losses: Vec<KnownLoss> = loss_counts
        .into_iter()
        .map(|(entity, count)| KnownLoss {
            reason: loss_reason(&entity).into(),
            entity,
            count,
        })
        .collect();
    for (entity, count) in property_losses {
        losses.push(KnownLoss {
            reason: "definição de propriedade não simples não importada".into(),
            entity,
            count,
        });
    }
    if complex > 0 {
        losses.push(KnownLoss {
            entity: "ENTIDADE COMPLEXA".into(),
            count: complex,
            reason: "instâncias de entidade complexa (mapeamento externo) não interpretadas".into(),
        });
    }
    warnings.append(&mut reader.warnings);
    if georeference.is_empty() {
        warnings.push(
            "Arquivo sem georreferenciamento (IfcMapConversion ou referência de IfcSite).".into(),
        );
    }
    elements.sort_by(|a, b| a.guid.cmp(&b.guid));
    Ok(InterpretedFile {
        schema,
        header,
        project_guid,
        project_name: opt_text(project.attr(2)),
        length_unit: unit,
        georeference,
        storeys,
        elements,
        losses,
        warnings,
        entity_count: file.instances.len(),
        content_sha256: crate::canonical::hash_bytes(content.as_bytes()),
        byte_count: content.len(),
    })
}

fn element_digest(element: &ReferenceElement) -> Result<String, IfcError> {
    let mut copy = element.clone();
    copy.step_id = 0;
    copy.content_sha256 = String::new();
    crate::canonical::digest(&copy).map_err(|e| IfcError::Entity {
        id: element.step_id,
        entity: element.ifc_type.clone(),
        reason: e.to_string(),
    })
}

fn property_value(value: &Value) -> Option<IfcProperty> {
    let Value::Typed(kind, inner) = value else {
        return None;
    };
    let value = match inner.as_ref() {
        Value::Text(text) => IfcValue::Text(text.chars().take(4096).collect()),
        Value::Real(number) => IfcValue::Number(*number),
        Value::Integer(number) => IfcValue::Integer(*number),
        Value::Enumeration(flag) if kind == "IFCBOOLEAN" => IfcValue::Boolean(flag == "T"),
        Value::Enumeration(flag) if kind == "IFCLOGICAL" => {
            IfcValue::Logical(match flag.as_str() {
                "T" => Some(true),
                "F" => Some(false),
                _ => None,
            })
        }
        Value::Enumeration(flag) => IfcValue::Text(flag.clone()),
        _ => return None,
    };
    Some(IfcProperty {
        value_type: kind.clone(),
        value,
    })
}

fn material_name(reader: &Reader, value: &Value) -> Option<String> {
    reader
        .reference(value, &["IFCMATERIAL"])
        .ok()
        .flatten()
        .and_then(|(_, r)| opt_text(r.attr(0)))
}

fn material_of(reader: &Reader, id: u64) -> Local<IfcMaterial> {
    let record = reader.record(id)?;
    Ok(match record.name.as_str() {
        "IFCMATERIAL" => IfcMaterial::Single {
            name: opt_text(record.attr(0)).unwrap_or_else(|| format!("Material #{id}")),
        },
        "IFCMATERIALLAYERSETUSAGE" => {
            let set = record
                .attr(0)
                .reference()
                .ok_or("conjunto de camadas ausente")?;
            material_of(reader, set)?
        }
        "IFCMATERIALLAYERSET" => {
            let mut layers = Vec::new();
            for layer in record.attr(0).list().iter().filter_map(Value::reference) {
                let layer = reader.record(layer)?;
                if layer.name != "IFCMATERIALLAYER" {
                    return Err(format!("camada {} não interpretada", layer.name));
                }
                layers.push(IfcMaterialLayer {
                    material: material_name(reader, layer.attr(0)),
                    thickness_m: reader.length(layer.attr(1), "espessura da camada")?,
                });
            }
            IfcMaterial::LayerSet {
                name: opt_text(record.attr(1)),
                layers,
            }
        }
        "IFCMATERIALPROFILESETUSAGE" => {
            let set = record
                .attr(0)
                .reference()
                .ok_or("conjunto de perfis ausente")?;
            material_of(reader, set)?
        }
        "IFCMATERIALPROFILESET" => {
            let mut profiles = Vec::new();
            for profile in record.attr(2).list().iter().filter_map(Value::reference) {
                let profile = reader.record(profile)?;
                profiles.push(IfcMaterialProfile {
                    material: material_name(reader, profile.attr(2)),
                    profile_name: reader
                        .reference(profile.attr(3), &[])
                        .ok()
                        .flatten()
                        .and_then(|(_, p)| opt_text(p.attr(1))),
                });
            }
            IfcMaterial::ProfileSet {
                name: opt_text(record.attr(0)),
                profiles,
            }
        }
        "IFCMATERIALLIST" => IfcMaterial::List {
            names: record
                .attr(0)
                .list()
                .iter()
                .filter_map(|m| material_name(reader, m))
                .collect(),
        },
        "IFCMATERIALCONSTITUENTSET" => IfcMaterial::Constituents {
            name: opt_text(record.attr(0)),
            names: record
                .attr(2)
                .list()
                .iter()
                .filter_map(Value::reference)
                .filter_map(|c| reader.record(c).ok())
                .filter_map(|c| material_name(reader, c.attr(2)))
                .collect(),
        },
        other => return Err(format!("associação {other} (#{id}) não interpretada")),
    })
}

fn representation(
    reader: &Reader,
    shape: u64,
    frame: Frame,
    category: ElementCategory,
) -> Local<Option<IfcGeometry>> {
    let shape = reader.record(shape)?;
    if shape.name != "IFCPRODUCTDEFINITIONSHAPE" {
        return Err(format!("representação {} não interpretada", shape.name));
    }
    let representations: Vec<_> = shape
        .attr(2)
        .list()
        .iter()
        .filter_map(Value::reference)
        .filter_map(|r| reader.record(r).ok().map(|record| (r, record)))
        .collect();
    let structural = matches!(
        category,
        ElementCategory::StructuralCurveMember | ElementCategory::StructuralPointConnection
    );
    if structural {
        for (_, rep) in &representations {
            if rep.name != "IFCTOPOLOGYREPRESENTATION" {
                continue;
            }
            // The first topological item is the analytical idealization.
            if let Some(item) = rep.attr(3).list().iter().find_map(Value::reference) {
                let item_record = reader.record(item)?;
                match item_record.name.as_str() {
                    "IFCEDGE" => {
                        let start = vertex(reader, item_record.attr(0))?;
                        let end = vertex(reader, item_record.attr(1))?;
                        return Ok(Some(IfcGeometry::Edge {
                            start_m: point3(frame.point(start))?,
                            end_m: point3(frame.point(end))?,
                        }));
                    }
                    "IFCVERTEXPOINT" => {
                        let at = vertex(reader, &Value::Reference(item))?;
                        return Ok(Some(IfcGeometry::Vertex {
                            position_m: point3(frame.point(at))?,
                        }));
                    }
                    other => return Err(format!("topologia {other} não interpretada")),
                }
            }
        }
    }
    let body = representations
        .iter()
        .find(|(_, r)| r.name == "IFCSHAPEREPRESENTATION" && r.attr(1).text() == Some("Body"))
        .or_else(|| {
            representations.iter().find(|(_, r)| {
                r.name == "IFCSHAPEREPRESENTATION" && r.attr(1).text() != Some("Axis")
            })
        });
    let Some((_, body)) = body else {
        return Ok(None);
    };
    let items: Vec<u64> = body
        .attr(3)
        .list()
        .iter()
        .filter_map(Value::reference)
        .collect();
    let mut notes = Vec::new();
    if items.len() > 1 {
        notes.push(format!(
            "representação com {} itens; somente o primeiro sólido interpretado",
            items.len()
        ));
    }
    let Some(first) = items.first() else {
        return Ok(None);
    };
    let geometry = item_geometry(reader, *first, frame, &mut notes, 0)?;
    Ok(Some(IfcGeometry::Extrusion(geometry)))
}

fn vertex(reader: &Reader, value: &Value) -> Local<Vector3<f64>> {
    let Some((_, record)) = reader.reference(value, &["IFCVERTEXPOINT"])? else {
        return Err("vértice ausente".into());
    };
    reader.cartesian(record.attr(0))
}

fn item_geometry(
    reader: &Reader,
    item: u64,
    frame: Frame,
    notes: &mut Vec<String>,
    depth: usize,
) -> Local<ExtrusionGeometry> {
    if depth > 8 {
        return Err("composição de itens acima de 8 níveis".into());
    }
    let record = reader.record(item)?;
    match record.name.as_str() {
        "IFCEXTRUDEDAREASOLID" => extrusion(reader, item, record, frame, notes.clone()),
        "IFCBOOLEANCLIPPINGRESULT" | "IFCBOOLEANRESULT" => {
            notes.push(format!(
                "operação booleana {} (#{item}) ignorada; geometria do primeiro operando",
                record.attr(0).enumeration().unwrap_or("?")
            ));
            let first = record
                .attr(1)
                .reference()
                .ok_or("primeiro operando ausente")?;
            item_geometry(reader, first, frame, notes, depth + 1)
        }
        "IFCMAPPEDITEM" => {
            let (_, map) = reader
                .reference(record.attr(0), &["IFCREPRESENTATIONMAP"])?
                .ok_or("IfcRepresentationMap ausente")?;
            let origin = reader.axis2_3d(map.attr(0))?;
            let target = reader.transform_operator(record.attr(1))?;
            let (_, mapped) = reader
                .reference(map.attr(1), &["IFCSHAPEREPRESENTATION"])?
                .ok_or("representação mapeada ausente")?;
            let items: Vec<u64> = mapped
                .attr(3)
                .list()
                .iter()
                .filter_map(Value::reference)
                .collect();
            if items.len() > 1 {
                notes.push(format!(
                    "representação mapeada com {} itens; somente o primeiro interpretado",
                    items.len()
                ));
            }
            let first = *items.first().ok_or("representação mapeada vazia")?;
            item_geometry(
                reader,
                first,
                frame.then(target).then(origin.inverse()),
                notes,
                depth + 1,
            )
        }
        other => Err(format!(
            "item geométrico {other} (#{item}) não interpretado"
        )),
    }
}

fn polygon_points(reader: &Reader, curve: u64) -> Local<Vec<[f64; 2]>> {
    let record = reader.record(curve)?;
    let mut points = Vec::new();
    match record.name.as_str() {
        "IFCPOLYLINE" => {
            for p in record.attr(0).list() {
                let v = reader.cartesian(p)?;
                if v.z != 0.0 {
                    return Err(format!("#{curve}: polilinha de perfil com coordenada z"));
                }
                points.push([v.x, v.y]);
            }
        }
        "IFCINDEXEDPOLYCURVE" => {
            let (_, list) = reader
                .reference(record.attr(0), &["IFCCARTESIANPOINTLIST2D"])?
                .ok_or("lista de pontos ausente")?;
            let coordinates: Vec<[f64; 2]> = list
                .attr(0)
                .list()
                .iter()
                .map(|pair| {
                    let values = pair.list();
                    if values.len() != 2 {
                        return Err(format!("#{curve}: ponto 2D inválido"));
                    }
                    Ok([
                        reader.length(&values[0], "coordenada do perfil")?,
                        reader.length(&values[1], "coordenada do perfil")?,
                    ])
                })
                .collect::<Result<_, _>>()?;
            match record.attr(1) {
                Value::Null => points = coordinates,
                segments => {
                    for segment in segments.list() {
                        let Value::Typed(kind, indices) = segment else {
                            return Err(format!("#{curve}: segmento inválido"));
                        };
                        if kind != "IFCLINEINDEX" {
                            return Err(format!(
                                "#{curve}: segmento {kind} (arco) não suportado no perfil"
                            ));
                        }
                        for index in indices.list() {
                            let i = index
                                .number()
                                .filter(|i| *i >= 1.0 && i.fract() == 0.0)
                                .ok_or("índice inválido")?
                                as usize;
                            let point = *coordinates.get(i - 1).ok_or("índice fora da lista")?;
                            if points.last() != Some(&point) {
                                points.push(point);
                            }
                        }
                    }
                }
            }
        }
        other => return Err(format!("contorno {other} não suportado no perfil")),
    }
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    if !(3..=512).contains(&points.len()) {
        return Err(format!("#{curve}: contorno deve ter de 3 a 512 vértices"));
    }
    Ok(points)
}

fn extrusion(
    reader: &Reader,
    item: u64,
    record: &Record,
    frame: Frame,
    mut notes: Vec<String>,
) -> Local<ExtrusionGeometry> {
    let solid = frame.then(reader.axis2_3d(record.attr(1))?);
    let direction = solid.rotation * reader.direction(record.attr(2), Vector3::z())?;
    let depth = reader.positive(record.attr(3), "Depth")?;
    let (profile_id, profile_record) = reader
        .reference(record.attr(0), &[])?
        .ok_or_else(|| format!("#{item}: perfil ausente"))?;
    let profile_name = opt_text(profile_record.attr(1));
    let (profile, profile_frame) = match profile_record.name.as_str() {
        "IFCRECTANGLEPROFILEDEF" => (
            IfcProfile::Rectangle {
                x_dim_m: reader.positive(profile_record.attr(3), "XDim")?,
                y_dim_m: reader.positive(profile_record.attr(4), "YDim")?,
            },
            reader.axis2_2d(profile_record.attr(2))?,
        ),
        "IFCCIRCLEPROFILEDEF" => (
            IfcProfile::Circle {
                radius_m: reader.positive(profile_record.attr(3), "Radius")?,
            },
            reader.axis2_2d(profile_record.attr(2))?,
        ),
        "IFCISHAPEPROFILEDEF" => {
            let fillet = match profile_record.attr(7) {
                Value::Null => None,
                value => Some(reader.length(value, "FilletRadius")?),
            };
            if fillet.is_some_and(|f| f > 0.0) {
                notes.push("raio de concordância do perfil I não representado na seção".into());
            }
            (
                IfcProfile::IShape {
                    overall_width_m: reader.positive(profile_record.attr(3), "OverallWidth")?,
                    overall_depth_m: reader.positive(profile_record.attr(4), "OverallDepth")?,
                    web_thickness_m: reader.positive(profile_record.attr(5), "WebThickness")?,
                    flange_thickness_m: reader
                        .positive(profile_record.attr(6), "FlangeThickness")?,
                    fillet_radius_m: fillet,
                },
                reader.axis2_2d(profile_record.attr(2))?,
            )
        }
        "IFCARBITRARYCLOSEDPROFILEDEF" => {
            let curve = profile_record
                .attr(2)
                .reference()
                .ok_or("contorno externo ausente")?;
            let points = polygon_points(reader, curve)?;
            let (centroid, area) = centroid(&points);
            if area.abs() < 1e-12 {
                return Err(format!("#{profile_id}: contorno com área nula"));
            }
            (
                IfcProfile::Polygon {
                    points_m: points
                        .iter()
                        .map(|p| [p[0] - centroid[0], p[1] - centroid[1]])
                        .collect(),
                },
                Frame {
                    origin: Vector3::new(centroid[0], centroid[1], 0.0),
                    rotation: Matrix3::identity(),
                },
            )
        }
        other => return Err(format!("perfil {other} (#{profile_id}) não suportado")),
    };
    let placed = solid.then(profile_frame);
    let start = placed.origin;
    let end = start + direction * depth;
    let profile_x = placed.rotation.column(0).into_owned();
    let profile_y = placed.rotation.column(1).into_owned();
    let normal = profile_x.cross(&profile_y);
    Ok(ExtrusionGeometry {
        profile,
        profile_entity: profile_record.name.clone(),
        profile_name,
        axis_start_m: point3(start)?,
        axis_end_m: point3(end)?,
        profile_x: array(profile_x),
        profile_y: array(profile_y),
        direction: array(direction),
        depth_m: depth,
        normal_extrusion: (direction.dot(&normal).abs() - 1.0).abs() < 1e-9,
        ignored_operations: notes,
    })
}

fn centroid(points: &[[f64; 2]]) -> ([f64; 2], f64) {
    let mut area = 0.0;
    let mut cx = 0.0;
    let mut cy = 0.0;
    let origin = points[0];
    for i in 0..points.len() {
        let a = [points[i][0] - origin[0], points[i][1] - origin[1]];
        let b = points[(i + 1) % points.len()];
        let b = [b[0] - origin[0], b[1] - origin[1]];
        let cross = a[0] * b[1] - b[0] * a[1];
        area += cross;
        cx += (a[0] + b[0]) * cross;
        cy += (a[1] + b[1]) * cross;
    }
    area *= 0.5;
    if area.abs() < 1e-15 {
        return (origin, 0.0);
    }
    (
        [origin[0] + cx / (6.0 * area), origin[1] + cy / (6.0 * area)],
        area,
    )
}
