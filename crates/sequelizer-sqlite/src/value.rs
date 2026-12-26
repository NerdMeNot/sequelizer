//! Values as text. `SQLite` keeps a type with each value, not with its
//! column, so they are read as they are kept: a number is written with
//! every digit it takes to read it back, never rounded.

use std::fmt::Write as _;

use rusqlite::types::ValueRef;
use sequelizer_engine::result::CELL_LIMIT;

/// `value` as text; `spare` holds it where it isn't text already. `None`
/// is NULL. Bytes past what a page keeps are left out unless `whole`.
pub(crate) fn text<'a>(value: ValueRef<'a>, whole: bool, spare: &'a mut String) -> Option<&'a str> {
    spare.clear();
    // Writing to a `String` doesn't fail.
    match value {
        ValueRef::Null => return None,
        ValueRef::Integer(number) => write!(spare, "{number}").ok(),
        ValueRef::Real(number) if number.is_infinite() => {
            // Written so that it reads back: too large for any number.
            spare.push_str(if number > 0.0 { "9e999" } else { "-9e999" });
            None
        }
        ValueRef::Real(number) => write!(spare, "{number:?}").ok(),
        ValueRef::Text(bytes) => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                return Some(text);
            }
            spare.push_str(&String::from_utf8_lossy(bytes));
            None
        }
        ValueRef::Blob(bytes) => {
            let shown = if whole {
                bytes
            } else {
                bytes.get(..CELL_LIMIT).unwrap_or(bytes)
            };
            spare.push_str("x'");
            for byte in shown {
                write!(spare, "{byte:02x}").ok();
            }
            spare.push('\'');
            None
        }
    };
    Some(spare)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_every_digit_and_bytes_are_said_to_be_bytes() {
        let mut spare = String::new();
        let mut of = |value| text(value, true, &mut spare).map(str::to_owned);
        assert_eq!(
            of(ValueRef::Real(0.1 + 0.2)).unwrap(),
            "0.30000000000000004"
        );
        assert_eq!(of(ValueRef::Real(2.0)).unwrap(), "2.0");
        assert_eq!(of(ValueRef::Real(f64::NEG_INFINITY)).unwrap(), "-9e999");
        assert_eq!(
            of(ValueRef::Integer(i64::MIN)).unwrap(),
            i64::MIN.to_string()
        );
        assert_eq!(of(ValueRef::Blob(&[0, 255])).unwrap(), "x'00ff'");
        assert_eq!(of(ValueRef::Text(b"a\xff")).unwrap(), "a\u{fffd}");
        assert_eq!(of(ValueRef::Null), None);
    }
}
