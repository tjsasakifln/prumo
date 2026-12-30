//! Bounded ISO 10303-21 (STEP physical file) reader for the IFC import profile.
//!
//! The reader is deliberately small: it tokenizes the clear-text encoding,
//! decodes string escapes, enforces byte, entity, nesting and reference-depth
//! limits, and rejects dangling or cyclic references before any IFC semantics
//! are interpreted. It never evaluates EXPRESS rules or derived attributes.
use std::collections::BTreeMap;

use super::IfcError;

/// Resource limits applied before and during parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepLimits {
    pub max_bytes: usize,
    pub max_entities: usize,
    pub max_nesting: usize,
    pub max_reference_depth: usize,
    pub max_string_bytes: usize,
}

impl Default for StepLimits {
    fn default() -> Self {
        Self {
            max_bytes: super::MAX_SOURCE_BYTES,
            max_entities: super::MAX_ENTITIES,
            max_nesting: 64,
            max_reference_depth: 128,
            max_string_bytes: 65_536,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `$`: attribute not provided.
    Null,
    /// `*`: derived attribute (value computed by the schema, not stored).
    Derived,
    Integer(i64),
    Real(f64),
    Text(String),
    Enumeration(String),
    Binary(String),
    Reference(u64),
    List(Vec<Value>),
    Typed(String, Box<Value>),
}

impl Value {
    pub fn reference(&self) -> Option<u64> {
        match self {
            Self::Reference(id) => Some(*id),
            _ => None,
        }
    }
    pub fn number(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Real(value) => Some(*value),
            Self::Typed(_, inner) => inner.number(),
            _ => None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            Self::Typed(_, inner) => inner.text(),
            _ => None,
        }
    }
    pub fn enumeration(&self) -> Option<&str> {
        match self {
            Self::Enumeration(value) => Some(value),
            _ => None,
        }
    }
    pub fn list(&self) -> &[Value] {
        match self {
            Self::List(values) => values,
            _ => &[],
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null | Self::Derived)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: String,
    pub params: Vec<Value>,
}

impl Record {
    pub fn attr(&self, index: usize) -> &Value {
        self.params.get(index).unwrap_or(&Value::Null)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Instance {
    Simple(Record),
    /// External mapping of a complex entity: partial records in file order.
    Complex(Vec<Record>),
}

#[derive(Clone, Debug)]
pub struct StepFile {
    pub header: Vec<Record>,
    pub instances: BTreeMap<u64, Instance>,
    /// Byte span of each instance in the source text, for provenance records.
    pub spans: BTreeMap<u64, (usize, usize)>,
}

impl StepFile {
    pub fn simple(&self, id: u64) -> Option<&Record> {
        match self.instances.get(&id) {
            Some(Instance::Simple(record)) => Some(record),
            _ => None,
        }
    }
    pub fn header(&self, name: &str) -> Option<&Record> {
        self.header.iter().find(|record| record.name == name)
    }
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    limits: StepLimits,
}

fn syntax(at: usize, reason: &str) -> IfcError {
    IfcError::Syntax {
        offset: at,
        reason: reason.into(),
    }
}

impl<'a> Lexer<'a> {
    fn skip(&mut self) -> Result<(), IfcError> {
        loop {
            while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
            if self.bytes[self.at..].starts_with(b"/*") {
                let start = self.at;
                let end = self.text[self.at + 2..]
                    .find("*/")
                    .ok_or_else(|| syntax(start, "comentário sem encerramento"))?;
                self.at += end + 4;
            } else {
                return Ok(());
            }
        }
    }
    fn peek(&mut self) -> Result<Option<u8>, IfcError> {
        self.skip()?;
        Ok(self.bytes.get(self.at).copied())
    }
    fn expect(&mut self, byte: u8) -> Result<(), IfcError> {
        if self.peek()? == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(syntax(self.at, &format!("esperado '{}'", char::from(byte))))
        }
    }
    fn keyword(&mut self) -> Result<String, IfcError> {
        self.skip()?;
        let start = self.at;
        while self.at < self.bytes.len()
            && (self.bytes[self.at].is_ascii_alphanumeric()
                || matches!(self.bytes[self.at], b'_' | b'-'))
        {
            self.at += 1;
        }
        if start == self.at || !self.bytes[start].is_ascii_alphabetic() {
            return Err(syntax(start, "palavra-chave esperada"));
        }
        if self.at - start > 128 {
            return Err(syntax(start, "palavra-chave excede 128 caracteres"));
        }
        Ok(self.text[start..self.at].to_ascii_uppercase())
    }
    fn statement(&mut self, keyword: &str) -> Result<(), IfcError> {
        let at = self.at;
        if self.keyword()? != keyword {
            return Err(syntax(at, &format!("esperado {keyword}")));
        }
        self.expect(b';')
    }
    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_digit() {
            self.at += 1;
        }
        self.at - start
    }
    fn number(&mut self) -> Result<Value, IfcError> {
        let start = self.at;
        if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
            self.at += 1;
        }
        if self.digits() == 0 {
            return Err(syntax(start, "número inválido"));
        }
        let mut real = false;
        if self.bytes.get(self.at) == Some(&b'.') {
            real = true;
            self.at += 1;
            self.digits();
        }
        if matches!(self.bytes.get(self.at), Some(b'E' | b'e')) {
            real = true;
            self.at += 1;
            if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(syntax(start, "expoente inválido"));
            }
        }
        let text = &self.text[start..self.at];
        if real {
            // STEP allows "1." and "1.E-5"; Rust accepts both spellings.
            let value: f64 = text
                .parse()
                .map_err(|_| syntax(start, "número real inválido"))?;
            if !value.is_finite() {
                return Err(syntax(start, "número real não finito"));
            }
            Ok(Value::Real(value))
        } else {
            text.parse()
                .map(Value::Integer)
                .map_err(|_| syntax(start, "inteiro fora do intervalo"))
        }
    }
    fn hex(&self, from: usize, count: usize) -> Result<u32, IfcError> {
        let digits = self
            .text
            .get(from..from + count)
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| syntax(from, "escape hexadecimal inválido"))?;
        u32::from_str_radix(digits, 16).map_err(|_| syntax(from, "escape hexadecimal inválido"))
    }
    /// Decodes `''`, `\\`, `\S\`, `\P?\`, `\X\hh`, `\X2\...\X0\` and `\X4\...\X0\`.
    fn string(&mut self) -> Result<String, IfcError> {
        let start = self.at;
        self.at += 1;
        let mut output = String::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err(syntax(start, "texto sem aspas de encerramento"));
            };
            if output.len() > self.limits.max_string_bytes {
                return Err(IfcError::ResourceLimit(format!(
                    "texto com mais de {} bytes",
                    self.limits.max_string_bytes
                )));
            }
            match byte {
                b'\'' if self.bytes.get(self.at + 1) == Some(&b'\'') => {
                    output.push('\'');
                    self.at += 2;
                }
                b'\'' => {
                    self.at += 1;
                    return Ok(output);
                }
                b'\\' => {
                    let rest = &self.bytes[self.at..];
                    if rest.starts_with(b"\\\\") {
                        output.push('\\');
                        self.at += 2;
                    } else if rest.starts_with(b"\\S\\") && rest.len() > 3 {
                        let c = rest[3];
                        if !(0x20..0x7f).contains(&c) {
                            return Err(syntax(self.at, "escape \\S\\ inválido"));
                        }
                        output.push(char::from(c + 128));
                        self.at += 4;
                    } else if rest.starts_with(b"\\P") && rest.len() > 3 && rest[3] == b'\\' {
                        // Code page directive: only ISO 8859-1 (A) is honoured by \S\.
                        self.at += 4;
                    } else if rest.starts_with(b"\\X\\") {
                        let code = self.hex(self.at + 3, 2)?;
                        output.push(
                            char::from_u32(code)
                                .ok_or_else(|| syntax(self.at, "caractere inválido"))?,
                        );
                        self.at += 5;
                    } else if rest.starts_with(b"\\X2\\") || rest.starts_with(b"\\X4\\") {
                        let width = if rest[2] == b'2' { 4 } else { 8 };
                        self.at += 4;
                        let mut units = Vec::new();
                        while !self.bytes[self.at..].starts_with(b"\\X0\\") {
                            units.push(self.hex(self.at, width)?);
                            self.at += width;
                        }
                        self.at += 4;
                        if width == 4 {
                            let units: Vec<u16> = units.into_iter().map(|u| u as u16).collect();
                            output.push_str(
                                &String::from_utf16(&units)
                                    .map_err(|_| syntax(start, "UTF-16 inválido em \\X2\\"))?,
                            );
                        } else {
                            for unit in units {
                                output.push(
                                    char::from_u32(unit).ok_or_else(|| {
                                        syntax(start, "UTF-32 inválido em \\X4\\")
                                    })?,
                                );
                            }
                        }
                    } else {
                        return Err(syntax(self.at, "barra invertida sem diretiva válida"));
                    }
                }
                b'\r' | b'\n' => {
                    // Line breaks inside strings are not part of the value.
                    self.at += 1;
                }
                byte if byte.is_ascii_control() => {
                    return Err(syntax(self.at, "caractere de controle em texto"));
                }
                _ => {
                    // Non-ASCII UTF-8 is tolerated (the input is already valid UTF-8).
                    let ch = self.text[self.at..]
                        .chars()
                        .next()
                        .ok_or_else(|| syntax(self.at, "texto inválido"))?;
                    output.push(ch);
                    self.at += ch.len_utf8();
                }
            }
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, IfcError> {
        if depth > self.limits.max_nesting {
            return Err(IfcError::ResourceLimit(format!(
                "aninhamento de listas acima de {}",
                self.limits.max_nesting
            )));
        }
        let at = self.at;
        match self.peek()? {
            Some(b'$') => {
                self.at += 1;
                Ok(Value::Null)
            }
            Some(b'*') => {
                self.at += 1;
                Ok(Value::Derived)
            }
            Some(b'#') => {
                self.at += 1;
                let start = self.at;
                if self.digits() == 0 {
                    return Err(syntax(at, "referência sem número"));
                }
                let id = self.text[start..self.at]
                    .parse()
                    .map_err(|_| syntax(at, "referência fora do intervalo"))?;
                Ok(Value::Reference(id))
            }
            Some(b'\'') => self.string().map(Value::Text),
            Some(b'"') => {
                self.at += 1;
                let start = self.at;
                while self.at < self.bytes.len() && self.bytes[self.at].is_ascii_hexdigit() {
                    self.at += 1;
                }
                let value = self.text[start..self.at].to_owned();
                self.expect(b'"')?;
                Ok(Value::Binary(value))
            }
            Some(b'.') => {
                self.at += 1;
                let start = self.at;
                while self.at < self.bytes.len()
                    && (self.bytes[self.at].is_ascii_alphanumeric() || self.bytes[self.at] == b'_')
                {
                    self.at += 1;
                }
                if start == self.at || self.bytes.get(self.at) != Some(&b'.') {
                    return Err(syntax(at, "enumeração inválida"));
                }
                let value = self.text[start..self.at].to_ascii_uppercase();
                self.at += 1;
                Ok(Value::Enumeration(value))
            }
            Some(b'(') => {
                self.at += 1;
                let mut values = Vec::new();
                if self.peek()? == Some(b')') {
                    self.at += 1;
                    return Ok(Value::List(values));
                }
                loop {
                    values.push(self.value(depth + 1)?);
                    match self.peek()? {
                        Some(b',') => self.at += 1,
                        Some(b')') => {
                            self.at += 1;
                            return Ok(Value::List(values));
                        }
                        _ => return Err(syntax(self.at, "esperado ',' ou ')'")),
                    }
                }
            }
            Some(b'+' | b'-' | b'0'..=b'9') => self.number(),
            Some(byte) if byte.is_ascii_alphabetic() => {
                let name = self.keyword()?;
                self.expect(b'(')?;
                let inner = self.value(depth + 1)?;
                self.expect(b')')?;
                Ok(Value::Typed(name, Box::new(inner)))
            }
            _ => Err(syntax(at, "valor de atributo inválido")),
        }
    }
    fn record(&mut self, depth: usize) -> Result<Record, IfcError> {
        let name = self.keyword()?;
        let at = self.at;
        let Value::List(params) = self.value(depth)? else {
            return Err(syntax(at, "lista de atributos esperada"));
        };
        Ok(Record { name, params })
    }
}

/// Parses the whole text. Nothing after `END-ISO-10303-21;` except whitespace
/// and comments is accepted.
pub fn parse(text: &str, limits: StepLimits) -> Result<StepFile, IfcError> {
    if text.len() > limits.max_bytes {
        return Err(IfcError::ResourceLimit(format!(
            "arquivo com {} bytes excede o limite de {} bytes",
            text.len(),
            limits.max_bytes
        )));
    }
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        at: 0,
        limits,
    };
    lexer.statement("ISO-10303-21")?;
    lexer.statement("HEADER")?;
    let mut header = Vec::new();
    loop {
        let at = lexer.at;
        let keyword = lexer.keyword()?;
        if keyword == "ENDSEC" {
            lexer.expect(b';')?;
            break;
        }
        lexer.at = at;
        header.push(lexer.record(0)?);
        lexer.expect(b';')?;
        if header.len() > 32 {
            return Err(syntax(at, "cabeçalho com registros em excesso"));
        }
    }
    let at = lexer.at;
    if lexer.keyword()? != "DATA" {
        return Err(syntax(at, "seção DATA esperada"));
    }
    if lexer.peek()? == Some(b'(') {
        // Named data sections (edition 3) carry a schema list we do not use.
        lexer.value(0)?;
    }
    lexer.expect(b';')?;
    let mut instances = BTreeMap::new();
    let mut spans = BTreeMap::new();
    loop {
        let start = {
            lexer.skip()?;
            lexer.at
        };
        match lexer.peek()? {
            Some(b'#') => {}
            _ => {
                let keyword = lexer.keyword()?;
                if keyword != "ENDSEC" {
                    return Err(syntax(start, "instância ou ENDSEC esperado"));
                }
                lexer.expect(b';')?;
                break;
            }
        }
        let Value::Reference(id) = lexer.value(0)? else {
            return Err(syntax(start, "identificador de instância inválido"));
        };
        if id == 0 {
            return Err(syntax(start, "identificador de instância nulo"));
        }
        lexer.expect(b'=')?;
        let instance = if lexer.peek()? == Some(b'(') {
            lexer.at += 1;
            let mut parts = Vec::new();
            while lexer.peek()? != Some(b')') {
                parts.push(lexer.record(1)?);
                if parts.len() > 32 {
                    return Err(syntax(start, "entidade complexa com partes em excesso"));
                }
            }
            lexer.at += 1;
            if parts.is_empty() {
                return Err(syntax(start, "entidade complexa vazia"));
            }
            Instance::Complex(parts)
        } else {
            Instance::Simple(lexer.record(0)?)
        };
        lexer.expect(b';')?;
        if instances.insert(id, instance).is_some() {
            return Err(IfcError::DuplicateInstance(id));
        }
        spans.insert(id, (start, lexer.at));
        if instances.len() > limits.max_entities {
            return Err(IfcError::ResourceLimit(format!(
                "mais de {} entidades",
                limits.max_entities
            )));
        }
    }
    let at = lexer.at;
    if lexer.keyword()? != "END-ISO-10303-21" {
        return Err(syntax(at, "END-ISO-10303-21 esperado"));
    }
    lexer.expect(b';')?;
    lexer.skip()?;
    if lexer.at != text.len() {
        return Err(syntax(lexer.at, "conteúdo após END-ISO-10303-21"));
    }
    let file = StepFile {
        header,
        instances,
        spans,
    };
    check_references(&file, limits.max_reference_depth)?;
    Ok(file)
}

fn references(value: &Value, output: &mut Vec<u64>) {
    match value {
        Value::Reference(id) => output.push(*id),
        Value::List(values) => values.iter().for_each(|v| references(v, output)),
        Value::Typed(_, inner) => references(inner, output),
        _ => {}
    }
}

fn instance_references(instance: &Instance) -> Vec<u64> {
    let mut output = Vec::new();
    match instance {
        Instance::Simple(record) => record
            .params
            .iter()
            .for_each(|v| references(v, &mut output)),
        Instance::Complex(parts) => parts
            .iter()
            .flat_map(|record| &record.params)
            .for_each(|v| references(v, &mut output)),
    }
    output
}

/// Rejects dangling references and cycles, and bounds the reference depth
/// (the longest chain of references starting at any instance).
fn check_references(file: &StepFile, max_depth: usize) -> Result<(), IfcError> {
    let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (id, instance) in &file.instances {
        let targets = instance_references(instance);
        for target in &targets {
            if !file.instances.contains_key(target) {
                return Err(IfcError::DanglingReference {
                    from: *id,
                    to: *target,
                });
            }
        }
        edges.insert(*id, targets);
    }
    // 0 = unvisited, 1 = on stack, 2 = done (depth known).
    let mut state: BTreeMap<u64, u8> = BTreeMap::new();
    let mut depth: BTreeMap<u64, usize> = BTreeMap::new();
    for root in file.instances.keys() {
        if state.get(root).copied().unwrap_or(0) == 2 {
            continue;
        }
        let mut stack: Vec<(u64, usize)> = vec![(*root, 0)];
        state.insert(*root, 1);
        while let Some((node, index)) = stack.last().copied() {
            let children = &edges[&node];
            if index < children.len() {
                stack.last_mut().expect("non-empty").1 += 1;
                let child = children[index];
                match state.get(&child).copied().unwrap_or(0) {
                    0 => {
                        state.insert(child, 1);
                        stack.push((child, 0));
                        if stack.len() > max_depth {
                            return Err(IfcError::ResourceLimit(format!(
                                "cadeia de referências com mais de {max_depth} níveis a partir de #{root}"
                            )));
                        }
                    }
                    1 => return Err(IfcError::ReferenceCycle(child)),
                    _ => {}
                }
            } else {
                let own = 1 + children
                    .iter()
                    .map(|child| depth.get(child).copied().unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                if own > max_depth {
                    return Err(IfcError::ResourceLimit(format!(
                        "cadeia de referências com mais de {max_depth} níveis a partir de #{node}"
                    )));
                }
                depth.insert(node, own);
                state.insert(node, 2);
                stack.pop();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(data: &str) -> String {
        format!(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION(('x'),'2;1');\nFILE_NAME('a','b',(''),(''),'p','s','');\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n{data}\nENDSEC;\nEND-ISO-10303-21;\n"
        )
    }

    #[test]
    fn decodes_escapes_numbers_and_complex_instances() {
        let file = parse(
            &wrap("#1=IFCLABELLED('it''s \\X2\\00E7\\X0\\\\X\\E3o \\S\\i',1.E-05,-2,.T.,$,*,(#2,IFCREAL(0.5)));\n#2=(IFCA(1)IFCB('x'));"),
            StepLimits::default(),
        )
        .unwrap();
        let record = file.simple(1).unwrap();
        assert_eq!(record.attr(0).text(), Some("it's ção é"));
        assert_eq!(record.attr(1).number(), Some(1e-5));
        assert_eq!(record.attr(2), &Value::Integer(-2));
        assert_eq!(record.attr(3).enumeration(), Some("T"));
        assert!(record.attr(4).is_null() && record.attr(5).is_null());
        assert_eq!(record.attr(6).list()[1].number(), Some(0.5));
        assert!(matches!(file.instances[&2], Instance::Complex(ref p) if p.len() == 2));
    }

    #[test]
    fn rejects_dangling_cycles_depth_and_trailing_bytes() {
        let limits = StepLimits::default();
        assert!(matches!(
            parse(&wrap("#1=IFCX(#9);"), limits),
            Err(IfcError::DanglingReference { from: 1, to: 9 })
        ));
        assert!(matches!(
            parse(&wrap("#1=IFCX(#2);#2=IFCX(#3);#3=IFCX(#1);"), limits),
            Err(IfcError::ReferenceCycle(_))
        ));
        let chain: String = (1..=10)
            .map(|i| format!("#{i}=IFCX(#{});", i + 1))
            .chain(["#11=IFCX($);".into()])
            .collect();
        let tight = StepLimits {
            max_reference_depth: 5,
            ..limits
        };
        assert!(matches!(
            parse(&wrap(&chain), tight),
            Err(IfcError::ResourceLimit(_))
        ));
        assert!(parse(&wrap(&chain), limits).is_ok());
        assert!(matches!(
            parse(&(wrap("#1=IFCX($);") + "junk"), limits),
            Err(IfcError::Syntax { .. })
        ));
        assert!(matches!(
            parse(&wrap("#1=IFCX($);#1=IFCX($);"), limits),
            Err(IfcError::DuplicateInstance(1))
        ));
        assert!(matches!(
            parse(&wrap("#1=IFCX('open);"), limits),
            Err(IfcError::Syntax { .. })
        ));
    }
}
