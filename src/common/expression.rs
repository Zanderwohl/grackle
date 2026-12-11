//! Grackle's words for what birdbrain reports. birdbrain returns enums and no text.

use birdbrain::{Arity, Error, ErrorKind, Expected, Type};

use crate::common::field::FieldError;
use crate::get;

pub fn type_name(ty: Type) -> String {
    match ty {
        Type::Number => get!("expression.type.number"),
        Type::Text => get!("expression.type.text"),
        Type::Bool => get!("expression.type.bool"),
        Type::Tuple(element, len) => get!("expression.type.tuple", "type", type_name(element.ty()), "n", len),
    }
}

pub fn field_message(error: &FieldError) -> String {
    match error {
        FieldError::NotLiteral(ty) => get!("field.problem.not_literal", "type", type_name(*ty)),
        FieldError::Expression { error, at: Some(at) } => get!("expression.error.at", "message", message(error), "n", at),
        FieldError::Expression { error, at: None } => message(error),
        FieldError::NotWhole(n) => get!("field.problem.not_whole", "n", short(*n)),
        FieldError::OutOfRange(n) => get!("field.problem.out_of_range", "n", short(*n)),
    }
}

/// A value as the table shows it: a fraction as the `f32` a field would make of it, so `0.1 + 0.2`
/// reads `0.3`.
pub fn show(value: &birdbrain::Value) -> String {
    match value {
        // A whole number is shown exactly, as a count field reads it.
        birdbrain::Value::Number(n) if n.fract() == 0.0 && n.abs() <= u32::MAX as f64 => (*n as i64).to_string(),
        birdbrain::Value::Number(n) => (*n as f32).to_string(),
        birdbrain::Value::Tuple(parts) => format!("({})", parts.iter().map(show).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

/// `error`'s message, placed by character in `source`, which starts `offset` characters into what
/// the user typed.
pub fn message_in(source: &str, error: &Error, offset: usize) -> String {
    match &error.span {
        Some(span) => {
            let at = source.get(..span.start).map_or(0, |before| before.chars().count()) + offset;
            get!("expression.error.at", "message", message(error), "n", at)
        }
        None => message(error),
    }
}

/// `1.333`, `400`. Outside 1e-3 to 1e9, three decimals would show 0 or dozens of digits, so those
/// are in exponent form.
pub fn short(n: f64) -> String {
    if n != 0.0 && !(1e-3..1e9).contains(&n.abs()) {
        return format!("{n:.3e}");
    }
    let fixed = format!("{n:.3}");
    fixed.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn message(error: &Error) -> String {
    match &error.kind {
        ErrorKind::UnexpectedChar(c) => get!("expression.error.unexpected_char", "char", c),
        ErrorKind::UnterminatedText => get!("expression.error.unterminated_text"),
        ErrorKind::UnterminatedName => get!("expression.error.unterminated_name"),
        ErrorKind::EmptyName => get!("expression.error.empty_name"),
        ErrorKind::BadEscape(c) => get!("expression.error.bad_escape", "char", c),
        ErrorKind::BadNumber => get!("expression.error.bad_number"),
        ErrorKind::Expected(expected) => get!(match expected {
            Expected::Expression => "expression.error.expected.expression",
            Expected::Then => "expression.error.expected.then",
            Expected::Else => "expression.error.expected.else",
            Expected::CloseParen => "expression.error.expected.close_paren",
            Expected::CommaOrCloseParen => "expression.error.expected.comma_or_close_paren",
            Expected::Component => "expression.error.expected.component",
            Expected::Index => "expression.error.expected.index",
            Expected::CloseBracket => "expression.error.expected.close_bracket",
            Expected::End => "expression.error.expected.end",
        }),
        ErrorKind::ChainedComparison => get!("expression.error.chained_comparison"),
        ErrorKind::TooDeep => get!("expression.error.too_deep"),
        ErrorKind::UnknownName(name) => get!("expression.error.unknown_name", "name", name),
        ErrorKind::UnknownFunction(name) => get!("expression.error.unknown_function", "name", name),
        ErrorKind::NotCalled(name) => get!("expression.error.not_called", "name", name),
        ErrorKind::NotAFunction(name) => get!("expression.error.not_a_function", "name", name),
        ErrorKind::ArgCount { expected: Arity::Exactly(n), found } => {
            get!("expression.error.arg_count", "expected", n, "found", found)
        }
        ErrorKind::ArgCount { expected: Arity::Between(lo, hi), found } => {
            get!("expression.error.arg_count_between", "lo", lo, "hi", hi, "found", found)
        }
        ErrorKind::ArgCount { expected: Arity::AtLeast(n), found } => {
            get!("expression.error.arg_count_at_least", "expected", n, "found", found)
        }
        ErrorKind::WrongType { expected, found } => {
            get!("expression.error.wrong_type", "expected", type_name(*expected), "found", type_name(*found))
        }
        ErrorKind::Mismatch { left, right } => {
            get!("expression.error.mismatch", "left", type_name(*left), "right", type_name(*right))
        }
        ErrorKind::TupleLength(n) => get!("expression.error.tuple_length", "n", n),
        ErrorKind::NestedTuple => get!("expression.error.nested_tuple"),
        ErrorKind::BadTuple => get!("expression.error.bad_tuple"),
        ErrorKind::NotATuple(ty) => get!("expression.error.not_a_tuple", "type", type_name(*ty)),
        ErrorKind::NoComponent { name, len } => get!("expression.error.no_component", "name", name, "n", len),
        ErrorKind::NoMember { object, member } => {
            get!("expression.error.no_member", "object", object.to_string(), "member", member.to_string())
        }
        ErrorKind::ObjectAsValue(name) => get!("expression.error.object_as_value", "name", name),
        ErrorKind::NotAnObject(ty) => get!("expression.error.not_an_object", "type", type_name(*ty)),
        ErrorKind::BadParamName(name) => get!("expression.error.bad_param_name", "name", name),
        ErrorKind::DuplicateParam(name) => get!("expression.error.duplicate_param", "name", name),
        ErrorKind::TooLarge => get!("expression.error.too_large"),
        ErrorKind::MissingInputs { .. } => get!("expression.error.missing_inputs"),
        ErrorKind::NotFinite => get!("expression.error.not_finite"),
        ErrorKind::TooManySteps => get!("expression.error.too_many_steps"),
        ErrorKind::TextTooLong => get!("expression.error.text_too_long"),
        ErrorKind::NoRandom => get!("expression.error.no_random"),
        ErrorKind::BadRandom => get!("expression.error.bad_random"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::field::Field;

    /// A missing key shows as `<key>`, and an unfilled slot as `{ name }`.
    fn worded(text: &str) -> bool {
        !text.contains("<expression.") && !text.contains("<field.") && !text.contains("{ ")
    }

    /// Breaks if a message's key is missing from the English file.
    #[test]
    fn every_message_has_its_words() {
        let fails = [
            "=1 +", "=nope", "=(1, 2, 3, 4, 5)", "=((1, 2), (1, 2))", "=3.x", "=(1, 2).w", "=sin(1, 2)",
            "=min()", "=1 + true", "=(1, 2).", "=\"a", "=1 < 2 < 3", "=1 2", "=sin", "=1 / 0", "=if true 1",
            "=`open", "=``", "=nope[1.5]", "=nope[1", "=(1, 2)[0]", "=random()", "=random(1)",
        ];
        let empty = birdbrain::Inputs::default();
        for source in fails {
            let error = Field::<f32>::new(source).resolve(&empty).unwrap_err();
            let text = field_message(&error);
            assert!(worded(&text), "{source}: {text}");
        }
        for error in [FieldError::NotLiteral(Type::Number), FieldError::NotWhole(1.5), FieldError::OutOfRange(-1.0)] {
            let text = field_message(&error);
            assert!(worded(&text), "{text}");
        }
        assert_eq!(show(&birdbrain::Value::Number(16_777_217.0)), "16777217");
        assert_eq!(show(&birdbrain::Value::Number(0.1 + 0.2)), "0.3");
        assert_eq!(short(4.0 / 3.0), "1.333");
        assert_eq!(short(400.0), "400");
        assert_eq!(short(-2.5), "-2.5");
        assert_eq!(short(1e-50), "1.000e-50");
        let tuple = type_name(Type::Tuple(birdbrain::Element::Number, 3));
        assert!(worded(&tuple), "{tuple}");
    }
}
