//! A weapon's number: a literal, or after a leading `=` a birdbrain expression worked out each
//! time the weapon fires, reading [`ShotInputs`] and drawing from a [`birdbrain::Random`]
//! ([documentation/weapon-formulas.md](../../documentation/weapon-formulas.md)).
//!
//! `Copy`, as the specs holding it are: an expression's text is interned for the process's life,
//! as a material's parameters are. [`Formula::get`] is the value from the last resolve, which the
//! loader sets from [`ShotInputs::NOMINAL`] so a bot or a preview reads a typical value.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use birdbrain::{Angles, Env, Error, ErrorKind, Program, Random, Value};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::common::field::{Field, FieldError, Radians, Wants};

/// Over-long or too many distinct expressions are refused, so a server's files cannot grow this
/// process's memory without bound.
const MOST_INTERNED: usize = 1 << 16;
const LONGEST_SOURCE: usize = 1024;

static INTERNED: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);

/// Each interned source compiled once, since damage is resolved again at every hit. Bounded by
/// [`MOST_INTERNED`].
static COMPILED: Mutex<Option<HashMap<&'static str, Result<Arc<Program>, Error>>>> = Mutex::new(None);

fn compiled(source: &'static str) -> Result<Arc<Program>, Error> {
    let mut compiled = COMPILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    compiled
        .get_or_insert_with(HashMap::new)
        .entry(source)
        .or_insert_with(|| Ok(Arc::new(birdbrain::compile(&birdbrain::parse(source)?, &[], &ShotEnv)?)))
        .clone()
}

static FAILED_AT_A_DISTANCE: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);

pub(crate) fn intern(source: &str) -> Option<&'static str> {
    if source.len() > LONGEST_SOURCE {
        return None;
    }
    let mut interned = INTERNED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let set = interned.get_or_insert_with(HashSet::new);
    if let Some(&known) = set.get(source) {
        return Some(known);
    }
    if set.len() >= MOST_INTERNED {
        return None;
    }
    let leaked: &'static str = Box::leak(source.to_owned().into_boxed_str());
    set.insert(leaked);
    Some(leaked)
}

/// What a formula reads. Every field of every weapon reads the same names, so an expression can
/// be moved between fields.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShotInputs {
    /// How far the barrels are spun up, 0 to 1; 1 on a weapon that does not rev.
    pub rev: f32,
    /// Seconds the barrels have been fully up to speed; [`ShotInputs::NOMINAL`]'s on a weapon
    /// that does not rev, so it reads as settled.
    pub revved: f32,
    /// Seconds since the first shot of the button's current burst.
    pub firing: f32,
    /// Shots of the burst before this one.
    pub shot: u32,
    /// Which pellet of the shot, from 0.
    pub pellet: u32,
    /// Meters to what was hit, for damage; [`REFERENCE_DISTANCE`] in every other field.
    pub distance: f32,
}

/// The distance a weapon's base damage is read at: what a crit triples, a shooter's own blast
/// takes, and bots and the editor read as typical.
pub const REFERENCE_DISTANCE: f32 = 5.0;

/// A first shot from still barrels, everything but damage reading the reference distance.
impl Default for ShotInputs {
    fn default() -> Self {
        ShotInputs { rev: 0.0, revved: 0.0, firing: 0.0, shot: 0, pellet: 0, distance: REFERENCE_DISTANCE }
    }
}

impl ShotInputs {
    pub const NAMES: [&'static str; 6] = ["rev", "revved", "firing", "shot", "pellet", "distance"];

    /// Fully spun up and settled, on a burst's first shot.
    pub const NOMINAL: ShotInputs = ShotInputs { rev: 1.0, revved: 10.0, firing: 0.0, shot: 0, pellet: 0, distance: REFERENCE_DISTANCE };

    fn values(&self) -> [f64; 6] {
        [self.rev as f64, self.revved as f64, self.firing as f64, self.shot as f64, self.pellet as f64, self.distance as f64]
    }
}

/// The inputs as slots, and no Variables: a weapon file has none. Angles are degrees, as in every
/// other Grackle expression.
struct ShotEnv;

impl Env for ShotEnv {
    fn input(&self, name: &str) -> Option<u16> {
        ShotInputs::NAMES.iter().position(|n| *n == name).map(|slot| slot as u16)
    }

    fn angles(&self) -> Angles {
        Angles::Degrees
    }

    fn value(&self, _: &str) -> Option<&Value> {
        None
    }

    fn function(&self, _: &str) -> Option<&std::sync::Arc<Program>> {
        None
    }
}

/// Every draw 0.5, for [`ShotInputs::NOMINAL`]: `random(a, b)` gives its middle.
pub fn halves() -> f64 {
    0.5
}

pub trait FormulaValue: Wants + Copy + Default + PartialEq + std::fmt::Debug + Serialize + DeserializeOwned + Send + Sync + 'static {
    /// One number to graph: a pair's length, an angle in degrees.
    fn plotted(self) -> f32;
}

impl FormulaValue for f32 {
    fn plotted(self) -> f32 {
        self
    }
}
impl FormulaValue for u32 {
    fn plotted(self) -> f32 {
        self as f32
    }
}
impl FormulaValue for Vec2 {
    fn plotted(self) -> f32 {
        self.length()
    }
}
impl FormulaValue for Radians {
    fn plotted(self) -> f32 {
        self.0.to_degrees()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
#[reflect(opaque, Clone, PartialEq, Debug, Default)]
pub struct Formula<T: FormulaValue> {
    value: T,
    /// Without its `=`. `None` for a literal, which `value` is.
    source: Option<&'static str>,
}

impl<T: FormulaValue> Default for Formula<T> {
    fn default() -> Self {
        Formula::of(T::default())
    }
}

impl<T: FormulaValue> From<T> for Formula<T> {
    fn from(value: T) -> Self {
        Formula::of(value)
    }
}

impl<T: FormulaValue> Formula<T> {
    pub const fn of(value: T) -> Self {
        Formula { value, source: None }
    }

    /// `text` is a literal, or `=` and an expression. `None` for neither, or an expression too
    /// long or one too many to keep.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().strip_prefix('=') {
            Some(expression) => Some(Formula { value: T::default(), source: Some(intern(expression.trim())?) }),
            None => T::literal(text).map(Formula::of),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Formula::default()
    }

    pub const fn get(&self) -> T {
        self.value
    }

    pub fn expression(&self) -> Option<&'static str> {
        self.source
    }

    /// `None` for an expression.
    pub fn literal_mut(&mut self) -> Option<&mut T> {
        match self.source {
            Some(_) => None,
            None => Some(&mut self.value),
        }
    }

    /// What reads back as this formula.
    pub fn text(&self) -> String {
        match self.source {
            Some(source) => format!("={source}"),
            None => self.value.write(),
        }
    }

    /// A literal gives itself.
    pub fn resolve(&self, inputs: &ShotInputs, random: &mut dyn Random) -> Result<T, FieldError> {
        let Some(source) = self.source else { return Ok(self.value) };
        let fail = |error: Error| {
            let at = error.span.as_ref().map(|span| source[..span.start].chars().count() + 2);
            FieldError::Expression { error, at }
        };
        let program = compiled(source).map_err(fail)?;
        if program.ty() != T::TYPE {
            let kind = ErrorKind::WrongType { expected: T::TYPE, found: program.ty() };
            return Err(FieldError::Expression { error: Error { kind, span: None }, at: None });
        }
        let value = birdbrain::evaluate_with(program, Vec::new(), &inputs.values(), random)
            .map_err(fail)?;
        T::from_value(value)
    }

    /// On an error the old value stays.
    pub fn settle(&mut self, inputs: &ShotInputs, random: &mut dyn Random) -> Result<(), FieldError> {
        self.value = self.resolve(inputs, random)?;
        Ok(())
    }
}

impl ShotInputs {
    /// The input an expression is graphed against, the times first. Never `distance`, which the
    /// weapon editor graphs for damage alone.
    pub fn graphed_by(source: &str) -> Option<&'static str> {
        ["revved", "firing", "rev", "shot", "pellet"].into_iter().find(|name| Self::reads(source, name))
    }

    pub fn reads(source: &str, name: &str) -> bool {
        source.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == name)
    }

    pub fn nominal_with(name: &str, at: f32) -> ShotInputs {
        let mut inputs = ShotInputs::NOMINAL;
        match name {
            "rev" => inputs.rev = at,
            "revved" => inputs.revved = at,
            "firing" => inputs.firing = at,
            "shot" => inputs.shot = at as u32,
            "pellet" => inputs.pellet = at as u32,
            "distance" => inputs.distance = at,
            _ => {}
        }
        inputs
    }
}

impl Formula<f32> {
    /// On an error, the settled value, warned about once per expression: the loader checks only
    /// [`REFERENCE_DISTANCE`].
    pub fn at_distance(&self, inputs: &ShotInputs, distance: f32, random: &mut dyn Random) -> f32 {
        self.resolve(&ShotInputs { distance, ..*inputs }, random).unwrap_or_else(|why| {
            if let Some(source) = self.source {
                let mut failed = FAILED_AT_A_DISTANCE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if failed.get_or_insert_with(HashSet::new).insert(source) {
                    warn!("the damage \"={source}\" does not resolve at {distance:.2} m ({why:?}); dealing its value at {REFERENCE_DISTANCE} m");
                }
            }
            self.value
        })
    }
}

impl Formula<Radians> {
    pub fn radians(&self) -> f32 {
        self.value.0
    }
}

/// A literal is written as a bare value. A format that is not human-readable (postcard, on the
/// wire) gets the value alone: a projectile carries its resolved spec.
impl<T: FormulaValue> Serialize for Formula<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !serializer.is_human_readable() {
            return self.value.serialize(serializer);
        }
        match self.source {
            Some(source) => serializer.serialize_str(&format!("={source}")),
            None => self.value.serialize_literal(serializer),
        }
    }
}

impl<'de, T: FormulaValue> Deserialize<'de> for Formula<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !deserializer.is_human_readable() {
            return T::deserialize(deserializer).map(Formula::of);
        }
        let field = Field::<T>::deserialize(deserializer)?;
        Formula::parse(field.source())
            .ok_or_else(|| serde::de::Error::custom(format!("{:?} is not a value or an expression", field.source())))
    }
}

/// A formula of any value type, for walking a spec by reflection.
pub trait AnyFormula {
    fn settle(&mut self, inputs: &ShotInputs, random: &mut dyn Random) -> Result<(), FieldError>;
    fn expression(&self) -> Option<&'static str>;
}

impl<T: FormulaValue> AnyFormula for Formula<T> {
    fn settle(&mut self, inputs: &ShotInputs, random: &mut dyn Random) -> Result<(), FieldError> {
        Formula::settle(self, inputs, random)
    }

    fn expression(&self) -> Option<&'static str> {
        self.source
    }
}

fn as_formula(value: &mut dyn PartialReflect) -> Option<&mut dyn AnyFormula> {
    // Each arm on its own, since a downcast's borrow lasts as long as what it returns.
    if value.try_downcast_ref::<Formula<f32>>().is_some() {
        return value.try_downcast_mut::<Formula<f32>>().map(|f| f as &mut dyn AnyFormula);
    }
    if value.try_downcast_ref::<Formula<u32>>().is_some() {
        return value.try_downcast_mut::<Formula<u32>>().map(|f| f as &mut dyn AnyFormula);
    }
    if value.try_downcast_ref::<Formula<Vec2>>().is_some() {
        return value.try_downcast_mut::<Formula<Vec2>>().map(|f| f as &mut dyn AnyFormula);
    }
    value.try_downcast_mut::<Formula<Radians>>().map(|f| f as &mut dyn AnyFormula)
}

/// Calls `visit` with every formula inside `value` and its path of field names, such as
/// `Hitscan.damage`. Stops at the first error `visit` gives.
pub fn visit_formulas<E>(
    value: &mut dyn PartialReflect,
    path: &str,
    visit: &mut dyn FnMut(&str, &mut dyn AnyFormula) -> Result<(), E>,
) -> Result<(), E> {
    use bevy::reflect::ReflectMut;
    if let Some(formula) = as_formula(value) {
        return visit(path, formula);
    }
    let join = |name: &str| if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") };
    match value.reflect_mut() {
        ReflectMut::Struct(value) => {
            for index in 0..value.field_len() {
                let name = value.name_at(index).unwrap_or_default().to_owned();
                if let Some(field) = value.field_at_mut(index) {
                    visit_formulas(field, &join(&name), visit)?;
                }
            }
        }
        ReflectMut::TupleStruct(value) => {
            for index in 0..value.field_len() {
                if let Some(field) = value.field_mut(index) {
                    visit_formulas(field, &join(&index.to_string()), visit)?;
                }
            }
        }
        ReflectMut::Enum(value) => {
            let variant = value.variant_name().to_owned();
            for index in 0..value.field_len() {
                let name = value.name_at(index).map(str::to_owned);
                if let Some(field) = value.field_at_mut(index) {
                    let at = match &name {
                        Some(name) => join(&format!("{variant}.{name}")),
                        None => join(&variant),
                    };
                    visit_formulas(field, &at, visit)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Resolves every formula in `value` in place, in field order, drawing from one `random`.
pub fn settle_all(
    value: &mut dyn PartialReflect,
    inputs: &ShotInputs,
    random: &mut dyn Random,
) -> Result<(), (String, FieldError)> {
    visit_formulas(value, "", &mut |path, formula| {
        formula.settle(inputs, random).map_err(|error| (path.to_owned(), error))
    })
}

/// Whether `value` holds any expression; a spec of literals needs no resolving.
pub fn has_expressions(value: &mut dyn PartialReflect) -> bool {
    visit_formulas(value, "", &mut |_, formula| match formula.expression() {
        Some(_) => Err(()),
        None => Ok(()),
    })
    .is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Reflect, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Debug)]
    struct Spec {
        damage: Formula<u32>,
        spread: Formula<Vec2>,
        inner: Option<Inner>,
    }

    #[derive(Reflect, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Debug)]
    struct Inner {
        speed: Formula<f32>,
    }

    #[test]
    fn literals_read_and_write_as_plain_values() {
        let spec: Spec = toml::from_str("damage = 12\nspread = [0.5, 0.25]\n[inner]\nspeed = 1.5").unwrap();
        assert_eq!(spec.damage.get(), 12);
        assert_eq!(spec.spread.get(), Vec2::new(0.5, 0.25));
        let written = toml::to_string(&spec).unwrap();
        assert!(written.contains("damage = 12"), "{written}");
        assert!(written.contains("speed = 1.5"), "{written}");
    }

    #[test]
    fn an_expression_resolves_against_the_shot() {
        let mut spec: Spec = toml::from_str("damage = \"=round(lerp(10, 20, rev))\"\nspread = \"=random_circle(revved)\"").unwrap();
        assert!(toml::to_string(&spec).unwrap().contains("\"=round(lerp(10, 20, rev))\""));
        let inputs = ShotInputs { rev: 0.5, revved: 2.0, ..default() };
        let mut draws = [0.25, 0.25].into_iter();
        let mut random = || draws.next().unwrap();
        settle_all(&mut spec, &inputs, &mut random).unwrap();
        assert_eq!(spec.damage.get(), 15);
        assert!((spec.spread.get() - Vec2::new(0.0, 1.0)).length() < 1e-6, "{:?}", spec.spread.get());
        assert!(has_expressions(&mut spec));
        assert!(!has_expressions(&mut Spec::default()));
    }

    /// A formula of the wrong type, or one reading a name that is not an input, is a problem with
    /// the field's path.
    #[test]
    fn a_bad_expression_names_its_field() {
        let mut spec = Spec { inner: Some(Inner { speed: Formula::parse("=nope").unwrap() }), ..default() };
        let (path, _) = settle_all(&mut spec, &ShotInputs::NOMINAL, &mut halves).unwrap_err();
        assert_eq!(path, "inner.Some.speed");
        let mut spec = Spec { damage: Formula::parse("=(1, 2)").unwrap(), ..default() };
        assert_eq!(settle_all(&mut spec, &ShotInputs::NOMINAL, &mut halves).unwrap_err().0, "damage");
        let mut spec = Spec { damage: Formula::parse("=10.5").unwrap(), ..default() };
        assert!(matches!(settle_all(&mut spec, &ShotInputs::NOMINAL, &mut halves), Err((_, FieldError::NotWhole(_)))));
    }

    #[test]
    fn the_wire_carries_the_value_alone() {
        let mut spec = Spec { damage: Formula::parse("=7").unwrap(), ..default() };
        settle_all(&mut spec, &ShotInputs::NOMINAL, &mut halves).unwrap();
        let bytes = postcard::to_allocvec(&spec).unwrap();
        let back: Spec = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(back.damage.get(), 7);
        assert_eq!(back.damage.expression(), None);
    }
}
