//! A literal, or after a leading `=` a birdbrain expression
//! ([documentation/variables.md](../../documentation/variables.md)).
//!
//! A literal is written to the file as the value it always was, so a file of plain numbers reads
//! and diffs as it did before fields existed; only an expression is written as text.

use std::collections::BTreeSet;
use std::marker::PhantomData;

use bevy::math::{Vec2, Vec3};
use bevy::reflect::Reflect;
use birdbrain::{Angles, Element, Env, Error, ErrorKind, Program, Type, Types, Value};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::prop::nice_f32::widen;

pub trait Wants: Sized {
    const TYPE: Type;
    fn literal(text: &str) -> Option<Self>;
    /// The source that reads back as `self`.
    fn write(&self) -> String;
    fn from_value(value: Value) -> Result<Self, FieldError>;
    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
    /// The source an expression would give: [`Wants::write`], but degrees for an angle.
    fn shown(&self) -> String {
        self.write()
    }
}

/// An angle in radians. A literal is radians; an expression gives degrees, which the inspector
/// shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Reflect, serde::Serialize, serde::Deserialize)]
pub struct Radians(pub f32);

/// Pitch, yaw and roll in radians, under the same rule as [`Radians`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RadiansXyz(pub Vec3);

#[derive(Debug, Clone, PartialEq)]
pub enum FieldError {
    NotLiteral(Type),
    /// `at` counts characters from 1, the `=` being character 1.
    Expression { error: Error, at: Option<usize> },
    NotWhole(f64),
    /// A negative or too large count, or a number an `f32` cannot hold.
    OutOfRange(f64),
}

#[derive(Debug, Clone)]
pub struct Field<T> {
    source: String,
    /// An expression's value from its last [`Field::update`] that succeeded. Not saved.
    resolved: Option<T>,
    wants: PhantomData<fn() -> T>,
}

/// Two literals by value, so `1.0` equals `1`; anything else by its text.
impl<T: Wants + PartialEq> PartialEq for Field<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self.literal(), other.literal()) {
            (Some(a), Some(b)) => a == b,
            _ => self.source == other.source,
        }
    }
}

impl<T: Wants + PartialEq> Eq for Field<T> {}

/// Consistent with `eq`: every literal hashes alike, since two equal values may be written
/// differently (`0` and `-0`), and anything else hashes as its text.
impl<T: Wants> std::hash::Hash for Field<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if self.literal().is_none() {
            self.source.hash(state);
        }
    }
}

impl<T: Wants> Default for Field<T>
where
    T: Default,
{
    fn default() -> Self {
        Field::of(&T::default())
    }
}

impl<T: Wants> Field<T> {
    pub fn new(source: impl Into<String>) -> Self {
        Field { source: source.into(), resolved: None, wants: PhantomData }
    }

    pub fn of(value: &T) -> Self {
        Field::new(value.write())
    }

    /// An expression whose value is already known, as a pick's is, so it stands before it resolves.
    pub fn known(source: impl Into<String>, value: T) -> Self {
        Field { source: source.into(), resolved: Some(value), wants: PhantomData }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn expression(&self) -> Option<&str> {
        self.source.strip_prefix('=')
    }

    /// The default stands in for an expression that never resolved; such a feature is not stood up.
    pub fn get(&self) -> T
    where
        T: Clone + Default,
    {
        self.value().unwrap_or_default()
    }

    pub fn literal(&self) -> Option<T> {
        match self.expression() {
            Some(_) => None,
            None => T::literal(&self.source),
        }
    }

    /// `None` for an expression that has never resolved.
    pub fn value(&self) -> Option<T>
    where
        T: Clone,
    {
        self.literal().or_else(|| self.resolved.clone())
    }

    /// Keeps the last value until the next [`Field::update`], so a feature does not jump while an
    /// expression is typed.
    pub fn set_source(&mut self, source: impl Into<String>) {
        if let Some(literal) = self.literal() {
            self.resolved = Some(literal);
        }
        self.source = source.into();
    }

    /// Takes `other`'s last value when both hold the same text, for a copy made through serde,
    /// which does not carry it.
    pub fn carry_value(&mut self, other: &Field<T>)
    where
        T: Clone,
    {
        if self.source == other.source {
            self.resolved = other.resolved.clone();
        }
    }

    /// Takes `other`'s value, whatever its text, for an expression that has none of its own.
    pub fn fall_back_on(&mut self, other: &Field<T>)
    where
        T: Clone,
    {
        if self.literal().is_none() {
            self.resolved = other.value();
        }
    }

    /// On an error the value from before stays.
    pub fn update(&mut self, env: &impl Env) -> Result<(), FieldError> {
        let value = self.resolve(env)?;
        if self.expression().is_some() {
            self.resolved = Some(value);
        }
        Ok(())
    }

    /// None for a literal or an expression that does not parse.
    pub fn reads(&self) -> BTreeSet<String> {
        self.expression()
            .map(|expression| birdbrain::names_read(expression, &[]))
            .unwrap_or_default()
    }

    /// By types alone, without running anything.
    pub fn check(&self, types: &impl Types) -> Result<(), FieldError> {
        let Some(expression) = self.expression() else {
            return self.literal().map(|_| ()).ok_or(FieldError::NotLiteral(T::TYPE));
        };
        let ast = birdbrain::parse(expression).map_err(|error| at_source(expression, error))?;
        let found = birdbrain::check(&ast, &[], &InDegrees(types))
            .map_err(|error| at_source(expression, error))?;
        wanted::<T>(found)
    }

    pub fn resolve(&self, env: &impl Env) -> Result<T, FieldError> {
        let Some(expression) = self.expression() else {
            return self.literal().ok_or(FieldError::NotLiteral(T::TYPE));
        };
        let fail = |error| at_source(expression, error);
        let ast = birdbrain::parse(expression).map_err(fail)?;
        let program = birdbrain::compile(&ast, &[], &InDegrees(env)).map_err(fail)?;
        wanted::<T>(program.ty())?;
        let value = birdbrain::evaluate(std::sync::Arc::new(program), Vec::new(), &[]).map_err(fail)?;
        T::from_value(value)
    }
}

fn wanted<T: Wants>(found: Type) -> Result<(), FieldError> {
    match found == T::TYPE {
        true => Ok(()),
        false => {
            let kind = ErrorKind::WrongType { expected: T::TYPE, found };
            Err(FieldError::Expression { error: Error { kind, span: None }, at: None })
        }
    }
}

/// Counted from 1, after the `=`.
fn at_source(expression: &str, error: Error) -> FieldError {
    let at = error.span.as_ref().map(|span| expression[..span.start].chars().count() + 2);
    FieldError::Expression { error, at }
}

/// Angles are degrees in both editors, whatever the host's own `Env` says.
struct InDegrees<'a, E>(&'a E);

impl<E: Env> Env for InDegrees<'_, E> {
    fn input(&self, name: &str) -> Option<u16> {
        self.0.input(name)
    }

    fn angles(&self) -> Angles {
        Angles::Degrees
    }

    fn value(&self, name: &str) -> Option<&Value> {
        self.0.value(name)
    }

    fn function(&self, name: &str) -> Option<&std::sync::Arc<Program>> {
        self.0.function(name)
    }

    fn is_object(&self, name: &str) -> bool {
        self.0.is_object(name)
    }

    fn member(&self, name: &str, chain: &[birdbrain::Member]) -> Option<&Value> {
        self.0.member(name, chain)
    }
}

impl<E: Types> Types for InDegrees<'_, E> {
    fn input(&self, name: &str) -> Option<u16> {
        self.0.input(name)
    }

    fn angles(&self) -> Angles {
        Angles::Degrees
    }

    fn ty(&self, name: &str) -> Option<Type> {
        self.0.ty(name)
    }

    fn is_object(&self, name: &str) -> bool {
        self.0.is_object(name)
    }

    fn member_ty(&self, name: &str, chain: &[birdbrain::Member]) -> Option<Type> {
        self.0.member_ty(name, chain)
    }
}

/// A field whose type is decided by what reads its value: a prop parameter's, whose type is its
/// default's in another file. Its source is always an expression, with or without a leading `=`,
/// so `0.5`, `true`, `"tall"` and `=story * 2` all read.
#[derive(Debug, Clone, Default)]
pub struct ValueField {
    source: String,
    resolved: Option<Value>,
}

impl PartialEq for ValueField {
    /// The source alone: the value is derived.
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl ValueField {
    pub fn new(source: impl Into<String>) -> Self {
        ValueField { source: source.into(), resolved: None }
    }

    fn expression(&self) -> &str {
        let trimmed = self.source.trim();
        trimmed.strip_prefix('=').unwrap_or(trimmed)
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Keeps the last value until the next update, as [`Field::set_source`] does.
    pub fn set_source(&mut self, source: impl Into<String>) {
        self.source = source.into();
    }

    pub fn value(&self) -> Option<&Value> {
        self.resolved.as_ref()
    }
}

impl AnyField for ValueField {
    fn source(&self) -> &str {
        &self.source
    }

    fn reads(&self) -> BTreeSet<String> {
        birdbrain::names_read(self.expression(), &[])
    }

    fn has_value(&self) -> bool {
        self.resolved.is_some()
    }

    fn update_in(&mut self, scope: &birdbrain::Scope) -> Result<(), FieldError> {
        let expression = self.expression();
        let value = scope.value(expression).map_err(|error| at_source(expression, error))?;
        self.resolved = Some(value);
        Ok(())
    }

    fn carry_from(&mut self, other: &dyn AnyField) {
        if let Some(other) = other.as_any().downcast_ref::<ValueField>()
            && other.source == self.source
        {
            self.resolved = other.resolved.clone();
        }
    }

    fn fall_back_on(&mut self, other: &dyn AnyField) {
        if let Some(other) = other.as_any().downcast_ref::<ValueField>()
            && other.resolved.is_some()
        {
            self.resolved = other.resolved.clone();
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn rewrite(&mut self, rewrite: &dyn Fn(&str) -> Option<String>) -> bool {
        let Some(renamed) = rewrite(self.expression()) else { return false };
        self.source = renamed;
        true
    }
}

impl Serialize for ValueField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[cfg(test)]
        if MARKING.with(std::cell::Cell::get) {
            return serializer.serialize_str(FIELD_MARK);
        }
        serializer.serialize_str(&self.source)
    }
}

impl<'de> Deserialize<'de> for ValueField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(ValueField::new(String::deserialize(deserializer)?))
    }
}

/// A field of any type, as a list of what a feature holds sees it.
pub trait AnyField {
    fn source(&self) -> &str;
    fn reads(&self) -> BTreeSet<String>;
    /// A literal, or an expression that has resolved at least once.
    fn has_value(&self) -> bool;
    fn update_in(&mut self, scope: &birdbrain::Scope) -> Result<(), FieldError>;
    /// [`Field::carry_value`] from a field of the same type; any other is ignored.
    fn carry_from(&mut self, other: &dyn AnyField);
    /// [`Field::fall_back_on`] a field of the same type; any other is ignored.
    fn fall_back_on(&mut self, other: &dyn AnyField);
    fn as_any(&self) -> &dyn std::any::Any;
    /// Replaces its expression with what `rewrite` makes of it, keeping its value. False if
    /// `rewrite` changed nothing.
    fn rewrite(&mut self, rewrite: &dyn Fn(&str) -> Option<String>) -> bool;
}

impl<T: Wants + Clone + 'static> AnyField for Field<T> {
    fn source(&self) -> &str {
        Field::source(self)
    }

    fn update_in(&mut self, scope: &birdbrain::Scope) -> Result<(), FieldError> {
        self.update(scope)
    }

    fn carry_from(&mut self, other: &dyn AnyField) {
        if let Some(other) = other.as_any().downcast_ref::<Field<T>>() {
            self.carry_value(other);
        }
    }

    fn fall_back_on(&mut self, other: &dyn AnyField) {
        if let Some(other) = other.as_any().downcast_ref::<Field<T>>() {
            Field::fall_back_on(self, other);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn rewrite(&mut self, rewrite: &dyn Fn(&str) -> Option<String>) -> bool {
        let Some(renamed) = self.expression().and_then(rewrite) else { return false };
        self.source = format!("={renamed}");
        true
    }

    fn has_value(&self) -> bool {
        self.resolved.is_some() || self.literal().is_some()
    }

    fn reads(&self) -> BTreeSet<String> {
        Field::reads(self)
    }
}

/// What every field serializes as inside [`marking_fields`], so a test can count the fields in a
/// serialized value whatever they hold.
#[cfg(test)]
pub const FIELD_MARK: &str = "@@field@@";

#[cfg(test)]
thread_local! {
    static MARKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub fn marking_fields<R>(f: impl FnOnce() -> R) -> R {
    MARKING.with(|marking| marking.set(true));
    let result = f();
    MARKING.with(|marking| marking.set(false));
    result
}

impl<T: Wants> Serialize for Field<T> {
    /// An expression, or a source that is no literal, as text; a literal as its value.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[cfg(test)]
        if MARKING.with(std::cell::Cell::get) {
            return serializer.serialize_str(FIELD_MARK);
        }
        match self.literal() {
            Some(value) => value.serialize_literal(serializer),
            None => serializer.serialize_str(&self.source),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Number(f64),
    Bool(bool),
    Numbers(Vec<f64>),
    Text(String),
}

impl<'de, T: Wants> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let source = match Written::deserialize(deserializer)? {
            Written::Number(n) => n.to_string(),
            Written::Bool(b) => b.to_string(),
            Written::Numbers(components) => tuple_source(&components),
            Written::Text(text) => text,
        };
        Ok(Field::new(source))
    }
}

fn tuple_source(components: &[f64]) -> String {
    let parts: Vec<String> = components.iter().map(f64::to_string).collect();
    format!("({})", parts.join(", "))
}

fn number(value: Value) -> Result<f64, FieldError> {
    match value {
        Value::Number(n) => Ok(n),
        other => unreachable!("the checker gave {other} as a number"),
    }
}

/// Rounds to nearest on every platform. A value that would become infinite, or zero when it is
/// not, is refused.
fn narrow(n: f64) -> Result<f32, FieldError> {
    let narrowed = n as f32;
    match narrowed.is_finite() && (narrowed != 0.0 || n == 0.0) {
        true => Ok(narrowed),
        false => Err(FieldError::OutOfRange(n)),
    }
}

fn whole<T: TryFrom<u64>>(n: f64) -> Result<T, FieldError> {
    if n.fract() != 0.0 {
        return Err(FieldError::NotWhole(n));
    }
    if n < 0.0 || n > u64::MAX as f64 {
        return Err(FieldError::OutOfRange(n));
    }
    T::try_from(n as u64).map_err(|_| FieldError::OutOfRange(n))
}

impl Wants for f32 {
    const TYPE: Type = Type::Number;

    fn literal(text: &str) -> Option<f32> {
        text.trim().parse::<f32>().ok().filter(|n| n.is_finite())
    }

    fn write(&self) -> String {
        self.to_string()
    }

    fn from_value(value: Value) -> Result<f32, FieldError> {
        narrow(number(value)?)
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(widen(*self))
    }
}

macro_rules! count {
    ($ty:ty) => {
        impl Wants for $ty {
            const TYPE: Type = Type::Number;

            fn literal(text: &str) -> Option<$ty> {
                text.trim().parse::<$ty>().ok()
            }

            fn write(&self) -> String {
                self.to_string()
            }

            fn from_value(value: Value) -> Result<$ty, FieldError> {
                whole(number(value)?)
            }

            fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                self.serialize(serializer)
            }
        }
    };
}

count!(u32);
count!(u8);

impl Wants for bool {
    const TYPE: Type = Type::Bool;

    fn literal(text: &str) -> Option<bool> {
        match text.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    fn write(&self) -> String {
        self.to_string()
    }

    fn from_value(value: Value) -> Result<bool, FieldError> {
        match value {
            Value::Bool(b) => Ok(b),
            other => unreachable!("the checker gave {other} as a bool"),
        }
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(*self)
    }
}

impl Wants for String {
    const TYPE: Type = Type::Text;

    fn literal(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    /// Text that itself starts with `=` is written as a quoted expression, so it does not read
    /// back as one.
    fn write(&self) -> String {
        match self.starts_with('=') {
            true => format!("=\"{}\"", self.replace('\\', "\\\\").replace('"', "\\\"")),
            false => self.clone(),
        }
    }

    fn from_value(value: Value) -> Result<String, FieldError> {
        match value {
            Value::Text(text) => Ok(text),
            other => unreachable!("the checker gave {other} as text"),
        }
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self)
    }
}

/// `(1, 2, 3)`, as birdbrain writes a tuple, or the same without parentheses.
fn components<const N: usize>(text: &str) -> Option<[f32; N]> {
    let text = text.trim();
    let inner = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(text);
    let parts: Vec<f32> = inner.split(',').map(f32::literal).collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn point<const N: usize>(value: Value) -> Result<[f32; N], FieldError> {
    let numbers = value.as_numbers().expect("the checker gave a tuple of numbers");
    let mut out = [0.0; N];
    for (slot, n) in out.iter_mut().zip(numbers) {
        *slot = narrow(n)?;
    }
    Ok(out)
}

/// As glam writes a vector, a tuple struct, so existing maps and props read unchanged.
fn serialize_point<S: Serializer>(name: &'static str, components: &[f32], serializer: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeTupleStruct;
    let mut tuple = serializer.serialize_tuple_struct(name, components.len())?;
    for &c in components {
        tuple.serialize_field(&widen(c))?;
    }
    tuple.end()
}

fn write_point(components: &[f32]) -> String {
    let parts: Vec<String> = components.iter().map(f32::to_string).collect();
    format!("({})", parts.join(", "))
}

impl Wants for Vec2 {
    const TYPE: Type = Type::Tuple(Element::Number, 2);

    fn literal(text: &str) -> Option<Vec2> {
        components::<2>(text).map(Vec2::from_array)
    }

    fn write(&self) -> String {
        write_point(&self.to_array())
    }

    fn from_value(value: Value) -> Result<Vec2, FieldError> {
        point::<2>(value).map(Vec2::from_array)
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_point("Vec2", &self.to_array(), serializer)
    }
}

/// A point as an expression reads it: a tuple of three numbers.
pub fn vec3_value(point: Vec3) -> Value {
    Value::Tuple(point.to_array().iter().map(|component| Value::Number(*component as f64)).collect())
}

impl Wants for Vec3 {
    const TYPE: Type = Type::Tuple(Element::Number, 3);

    fn literal(text: &str) -> Option<Vec3> {
        components::<3>(text).map(Vec3::from_array)
    }

    fn write(&self) -> String {
        write_point(&self.to_array())
    }

    fn from_value(value: Value) -> Result<Vec3, FieldError> {
        point::<3>(value).map(Vec3::from_array)
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_point("Vec3", &self.to_array(), serializer)
    }
}

impl Wants for Radians {
    const TYPE: Type = Type::Number;

    fn literal(text: &str) -> Option<Radians> {
        f32::literal(text).map(Radians)
    }

    fn write(&self) -> String {
        self.0.write()
    }

    fn shown(&self) -> String {
        self.0.to_degrees().write()
    }

    fn from_value(value: Value) -> Result<Radians, FieldError> {
        f32::from_value(value).map(|degrees| Radians(degrees.to_radians()))
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_literal(serializer)
    }
}

impl Wants for RadiansXyz {
    const TYPE: Type = Vec3::TYPE;

    fn literal(text: &str) -> Option<RadiansXyz> {
        Vec3::literal(text).map(RadiansXyz)
    }

    fn write(&self) -> String {
        self.0.write()
    }

    fn shown(&self) -> String {
        self.0.map(f32::to_degrees).write()
    }

    fn from_value(value: Value) -> Result<RadiansXyz, FieldError> {
        Vec3::from_value(value).map(|degrees| RadiansXyz(degrees.map(f32::to_radians)))
    }

    fn serialize_literal<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_literal(serializer)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct Vars(BTreeMap<String, Value>);

    impl Vars {
        fn with(mut self, name: &str, value: Value) -> Vars {
            self.0.insert(name.into(), value);
            self
        }
    }

    impl Env for Vars {
        fn value(&self, name: &str) -> Option<&Value> {
            self.0.get(name)
        }

        fn function(&self, _: &str) -> Option<&std::sync::Arc<Program>> {
            None
        }
    }

    impl Types for Vars {
        fn ty(&self, name: &str) -> Option<Type> {
            self.0.get(name).map(Value::ty)
        }
    }

    fn vars() -> Vars {
        Vars::default()
            .with("story", Value::Number(4.0))
            .with("corner", Value::numbers(&[1.0, 0.0, 2.0]).unwrap())
            .with("label", Value::Text("hall".into()))
    }

    #[test]
    fn bad_text_keeps_the_number_it_replaced() {
        let mut field = Field::of(&250_000.0f32);
        field.set_source("abc");
        assert_eq!(field.value(), Some(250_000.0));
    }

    #[test]
    fn an_angle_literal_is_radians_and_an_expression_degrees() {
        let quarter = std::f32::consts::FRAC_PI_2;
        assert_eq!(Field::<Radians>::new("1.5").resolve(&vars()), Ok(Radians(1.5)));
        let turned = Field::<Radians>::new("=story * 22.5").resolve(&vars()).unwrap();
        assert!((turned.0 - quarter).abs() < 1e-6);
        assert_eq!(Radians(quarter).shown(), "90");
        let xyz = Field::<RadiansXyz>::new("=(0, 90, 0)").resolve(&vars()).unwrap();
        assert!((xyz.0.y - quarter).abs() < 1e-6);
        assert_eq!(ron::to_string(&Field::of(&Radians(1.5))).unwrap(), "1.5");
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Holder {
        height: Field<f32>,
        sides: Field<u32>,
        open: Field<bool>,
        name: Field<String>,
        at: Field<Vec3>,
    }

    fn holder(height: &str, at: &str) -> Holder {
        Holder {
            height: Field::new(height),
            sides: Field::new("6"),
            open: Field::new("true"),
            name: Field::new("crate"),
            at: Field::new(at),
        }
    }

    #[test]
    fn literals_are_written_as_the_values_they_were() {
        let ron = ron::to_string(&holder("0.05", "(1, 0.1, -2)")).unwrap();
        assert_eq!(ron, r#"(height:0.05,sides:6,open:true,name:"crate",at:(1.0,0.1,-2.0))"#);
        let toml = toml::to_string(&holder("0.05", "1, 0.1, -2")).unwrap();
        assert_eq!(toml, "height = 0.05\nsides = 6\nopen = true\nname = \"crate\"\nat = [1.0, 0.1, -2.0]\n");
    }

    #[test]
    fn expressions_are_written_as_text() {
        let ron = ron::to_string(&holder("=story * 2", "=corner")).unwrap();
        assert!(ron.contains(r#"height:"=story * 2""#) && ron.contains(r#"at:"=corner""#), "{ron}");
    }

    #[test]
    fn a_field_reads_back_as_it_was_written() {
        for (height, at) in [("0.05", "(1, 0.1, -2)"), ("=story * 2", "=corner + (0, story, 0)"), ("lots", "(1, 2)")] {
            let written = holder(height, at);
            let from_ron: Holder = ron::from_str(&ron::to_string(&written).unwrap()).unwrap();
            let from_toml: Holder = toml::from_str(&toml::to_string(&written).unwrap()).unwrap();
            for read in [from_ron, from_toml] {
                assert_eq!(read.height.resolve(&vars()), written.height.resolve(&vars()));
                assert_eq!(read.at.resolve(&vars()), written.at.resolve(&vars()));
            }
        }
    }

    #[test]
    fn a_vector_reads_as_glam_wrote_it() {
        let from_glam = ron::to_string(&Vec3::new(1.0, 0.5, -2.0)).unwrap();
        let field: Field<Vec3> = ron::from_str(&from_glam).unwrap();
        assert_eq!(field.literal(), Some(Vec3::new(1.0, 0.5, -2.0)));
        assert_eq!(ron::to_string(&field).unwrap(), from_glam);
    }

    #[test]
    fn expressions_resolve_against_the_variables_above() {
        let v = vars();
        assert_eq!(Field::<f32>::new("=story * 2").resolve(&v), Ok(8.0));
        assert_eq!(Field::<Vec3>::new("=corner + (0, story, 0)").resolve(&v), Ok(Vec3::new(1.0, 4.0, 2.0)));
        assert_eq!(Field::<Vec2>::new("=corner.xz").resolve(&v), Ok(Vec2::new(1.0, 2.0)));
        assert_eq!(Field::<String>::new(r#"=label + " east""#).resolve(&v), Ok("hall east".into()));
        assert_eq!(Field::<bool>::new("=story > 3").resolve(&v), Ok(true));
        assert_eq!(Field::<u32>::new("=story + 2").resolve(&v), Ok(6));
        assert!(Field::<f32>::new("=story * 2").check(&v).is_ok());
        assert_eq!(Field::<f32>::new("=corner.y + story").reads(), ["corner", "story"].map(String::from).into());
    }

    #[test]
    fn angles_are_degrees() {
        assert_eq!(Field::<f32>::new("=cos(90)").resolve(&vars()), Ok(0.0));
        assert_eq!(Field::<f32>::new("=atan2(1, 1)").resolve(&vars()), Ok(45.0));
    }

    #[test]
    fn a_count_refuses_a_fraction() {
        let v = vars();
        assert_eq!(Field::<u32>::new("=story / 3").resolve(&v), Err(FieldError::NotWhole(4.0 / 3.0)));
        assert_eq!(Field::<u32>::new("=round(story / 3)").resolve(&v), Ok(1));
        assert_eq!(Field::<u8>::new("=story * 100").resolve(&v), Err(FieldError::OutOfRange(400.0)));
        assert_eq!(Field::<u32>::new("=-story").resolve(&v), Err(FieldError::OutOfRange(-4.0)));
        assert_eq!(Field::<u32>::new("6.5").resolve(&v), Err(FieldError::NotLiteral(Type::Number)));
    }

    #[test]
    fn a_failure_says_what_and_where() {
        let v = vars();
        assert_eq!(Field::<f32>::new("tall").resolve(&v), Err(FieldError::NotLiteral(Type::Number)));
        let Err(FieldError::Expression { error, at }) = Field::<f32>::new("=story + nope").resolve(&v) else {
            panic!("an unknown name resolves")
        };
        assert_eq!((error.kind, at), (ErrorKind::UnknownName("nope".into()), Some(10)));
        let Err(FieldError::Expression { error, .. }) = Field::<f32>::new("=corner").check(&v) else {
            panic!("a point checks as a number")
        };
        assert_eq!(
            error.kind,
            ErrorKind::WrongType { expected: Type::Number, found: Type::Tuple(Element::Number, 3) }
        );
        assert_eq!(Field::<f32>::new("=1e39").resolve(&v), Err(FieldError::OutOfRange(1e39)));
        assert_eq!(Field::<f32>::new("=1e-50").resolve(&v), Err(FieldError::OutOfRange(1e-50)));
        assert_eq!(Field::<f32>::new("=story - 4").resolve(&v), Ok(0.0));
    }

    #[test]
    fn literals_compare_by_value() {
        assert_eq!(Field::<f32>::new("1.0"), Field::<f32>::new("1"));
        assert_eq!(Field::<f32>::new("0.50"), Field::of(&0.5));
        assert_ne!(Field::<f32>::new("=story"), Field::<f32>::new("=story "));
        assert_ne!(Field::<f32>::new("1"), Field::<f32>::new("=1"));
    }

    #[test]
    fn marking_writes_every_field_as_the_mark() {
        let text = marking_fields(|| serde_json::to_string(&holder("0.05", "=corner")).unwrap());
        assert_eq!(text.matches(&format!("\"{FIELD_MARK}\"")).count(), 5, "{text}");
        assert!(!serde_json::to_string(&holder("0.05", "=corner")).unwrap().contains(FIELD_MARK));
    }

    #[test]
    fn text_starting_with_an_equals_sign_stays_text() {
        let field = Field::of(&String::from("=not an expression"));
        assert_eq!(field.resolve(&vars()), Ok("=not an expression".into()));
    }
}
