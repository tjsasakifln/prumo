//! Values declared by the user: who gives them, why and, when they come from a
//! design code, exactly where they are. The product never supplies them.
use serde::{Deserialize, Serialize};

pub const MAX_TEXT_CHARACTERS: usize = 2_000;

/// Who gives a value and why. Both texts are mandatory and recorded.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ValueOrigin {
    pub source: String,
    pub justification: String,
}

pub fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= max
        && !value.chars().any(|c| c.is_control() && c != '\n')
}

impl ValueOrigin {
    pub fn stated(&self) -> bool {
        text(&self.source, MAX_TEXT_CHARACTERS) && text(&self.justification, MAX_TEXT_CHARACTERS)
    }
}

/// Exact place of a value in a standard, read by the user in an authorised
/// copy. The product keeps the reference, not the text.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NormReference {
    /// For example the number of the standard.
    pub norm: String,
    pub edition: String,
    /// Clause, table or figure.
    pub item: String,
    /// When the value applies.
    pub condition: String,
    /// Who read it.
    pub informed_by: String,
}

impl NormReference {
    pub fn stated(&self) -> bool {
        [
            &self.norm,
            &self.edition,
            &self.item,
            &self.condition,
            &self.informed_by,
        ]
        .iter()
        .all(|t| text(t, MAX_TEXT_CHARACTERS))
    }
}

/// A number with its reference. `value` is in the SI unit named by the field
/// that carries it, or dimensionless.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Coefficient {
    pub value: f64,
    pub reference: NormReference,
}

impl Coefficient {
    /// Error message when the reference is incomplete or the value is outside
    /// `[min, max]`.
    pub fn error(&self, what: &str, min: f64, max: f64) -> Option<String> {
        if !self.reference.stated() {
            return Some(format!(
                "{what}: informe norma, edição, item, condição de aplicação e quem informou"
            ));
        }
        (!self.value.is_finite() || self.value < min || self.value > max)
            .then(|| format!("{what}: valor {} fora de [{min}, {max}]", self.value))
    }
}

/// Refusal with a stable code.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub code: String,
    pub message: String,
}

pub fn refusal(code: &str, message: impl Into<String>) -> Refusal {
    Refusal {
        code: code.into(),
        message: message.into(),
    }
}
