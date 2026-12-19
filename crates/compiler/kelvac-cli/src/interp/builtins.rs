use kelvac_ir::BuiltinOp;

use super::eval::{as_f64, as_i32, format_display, is_truthy};
use super::{InterpError, IrValue};

pub(super) fn eval_builtin(op: BuiltinOp, args: &[IrValue]) -> Result<IrValue, InterpError> {
    let str_arg = |idx: usize| -> String { args.get(idx).map_or_else(String::new, format_display) };
    match op {
        BuiltinOp::StrTrim => Ok(IrValue::Str(str_arg(0).trim().to_owned())),
        BuiltinOp::StrTrimStart => Ok(IrValue::Str(str_arg(0).trim_start().to_owned())),
        BuiltinOp::StrTrimEnd => Ok(IrValue::Str(str_arg(0).trim_end().to_owned())),
        BuiltinOp::StrToLowerCase => Ok(IrValue::Str(str_arg(0).to_lowercase())),
        BuiltinOp::StrToUpperCase => Ok(IrValue::Str(str_arg(0).to_uppercase())),
        BuiltinOp::StrIncludes => Ok(IrValue::Bool(str_arg(0).contains(&str_arg(1)))),
        BuiltinOp::StrStartsWith => Ok(IrValue::Bool(str_arg(0).starts_with(&str_arg(1)))),
        BuiltinOp::StrEndsWith => Ok(IrValue::Bool(str_arg(0).ends_with(&str_arg(1)))),
        BuiltinOp::StrReplace => {
            let s = str_arg(0);
            let from = str_arg(1);
            let to = str_arg(2);
            Ok(IrValue::Str(s.replacen(&from, &to, 1)))
        }
        BuiltinOp::StrSplit => {
            let s = str_arg(0);
            let sep = str_arg(1);
            let parts = if sep.is_empty() {
                s.chars().map(|c| IrValue::Str(c.to_string())).collect()
            } else {
                s.split(&sep).map(|p| IrValue::Str(p.to_owned())).collect()
            };
            Ok(IrValue::List(parts))
        }
        BuiltinOp::StrSlice => {
            let s = str_arg(0);
            let units: Vec<u16> = s.encode_utf16().collect();
            let len = units.len() as i32;
            let raw_start = args.get(1).map_or(Ok(0), as_i32)?;
            let raw_end = args.get(2).map_or(Ok(len), as_i32)?;
            let start = if raw_start < 0 {
                len.saturating_add(raw_start).max(0)
            } else {
                raw_start.min(len)
            } as usize;
            let end = if raw_end < 0 {
                len.saturating_add(raw_end).max(0)
            } else {
                raw_end.min(len)
            } as usize;
            let sliced = if start < end {
                String::from_utf16_lossy(&units[start..end])
            } else {
                String::new()
            };
            Ok(IrValue::Str(sliced))
        }
        BuiltinOp::EncodeUriComponent => Ok(IrValue::Str(encode_uri_component(&str_arg(0)))),
        BuiltinOp::ArrJoin => {
            let sep = if args.len() > 1 {
                str_arg(1)
            } else {
                ",".to_owned()
            };
            let Some(IrValue::List(items) | IrValue::Tuple(items)) = args.first() else {
                return Ok(IrValue::Str(String::new()));
            };
            let joined = items
                .iter()
                .map(format_display)
                .collect::<Vec<_>>()
                .join(&sep);
            Ok(IrValue::Str(joined))
        }
        BuiltinOp::ArrIncludes => {
            let Some(IrValue::List(items) | IrValue::Tuple(items) | IrValue::Set(items)) =
                args.first()
            else {
                return Ok(IrValue::Bool(false));
            };
            let needle = args.get(1).unwrap_or(&IrValue::Null);
            Ok(IrValue::Bool(items.iter().any(|x| values_equal(x, needle))))
        }
        BuiltinOp::ArrSlice => {
            let Some(IrValue::List(items) | IrValue::Tuple(items)) = args.first() else {
                return Ok(IrValue::List(Vec::new()));
            };
            let len = items.len() as i32;
            let raw_start = args.get(1).map_or(Ok(0), as_i32)?;
            let raw_end = args.get(2).map_or(Ok(len), as_i32)?;
            let start = if raw_start < 0 {
                len.saturating_add(raw_start).max(0)
            } else {
                raw_start.min(len)
            } as usize;
            let end = if raw_end < 0 {
                len.saturating_add(raw_end).max(0)
            } else {
                raw_end.min(len)
            } as usize;
            let out = if start < end {
                items[start..end].to_vec()
            } else {
                Vec::new()
            };
            Ok(IrValue::List(out))
        }
        BuiltinOp::ArrAt => {
            let Some(IrValue::List(items) | IrValue::Tuple(items)) = args.first() else {
                return Ok(IrValue::Null);
            };
            let len = items.len() as i32;
            let raw = args.get(1).map_or(Ok(0), as_i32)?;
            let idx = if raw < 0 {
                len.saturating_add(raw)
            } else {
                raw
            };
            if idx < 0 || idx >= len {
                Ok(IrValue::Null)
            } else {
                Ok(items[idx as usize].clone())
            }
        }
        BuiltinOp::MathFloor => {
            let v = args.first().map_or(Ok(0.0), as_f64)?;
            Ok(IrValue::F64(v.floor()))
        }
        BuiltinOp::MathCeil => {
            let v = args.first().map_or(Ok(0.0), as_f64)?;
            Ok(IrValue::F64(v.ceil()))
        }
        BuiltinOp::MathRound => {
            let v = args.first().map_or(Ok(0.0), as_f64)?;
            let rounded = if v.is_nan() || v.is_infinite() || v == 0.0 {
                v
            } else if (-0.5..0.0).contains(&v) {
                -0.0
            } else {
                (v + 0.5).floor()
            };
            Ok(IrValue::F64(rounded))
        }
        BuiltinOp::MathAbs => {
            let v = args.first().map_or(Ok(0.0), as_f64)?;
            Ok(IrValue::F64(v.abs()))
        }
        BuiltinOp::MathMin => {
            let mut acc = f64::INFINITY;
            for a in args {
                let v = as_f64(a)?;
                if v.is_nan() {
                    return Ok(IrValue::F64(f64::NAN));
                }
                if v < acc || (v == 0.0 && acc == 0.0 && v.is_sign_negative()) {
                    acc = v;
                }
            }
            Ok(IrValue::F64(acc))
        }
        BuiltinOp::MathMax => {
            let mut acc = f64::NEG_INFINITY;
            for a in args {
                let v = as_f64(a)?;
                if v.is_nan() {
                    return Ok(IrValue::F64(f64::NAN));
                }
                if v > acc || (v == 0.0 && acc == 0.0 && v.is_sign_positive()) {
                    acc = v;
                }
            }
            Ok(IrValue::F64(acc))
        }
        BuiltinOp::ToNumber => {
            let v = match args.first() {
                None | Some(IrValue::Null) => 0.0,
                Some(IrValue::Bool(b)) => {
                    if *b {
                        1.0
                    } else {
                        0.0
                    }
                }
                Some(IrValue::Str(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        0.0
                    } else {
                        trimmed.parse::<f64>().unwrap_or(f64::NAN)
                    }
                }
                Some(other) => as_f64(other).unwrap_or(f64::NAN),
            };
            Ok(IrValue::F64(v))
        }
        BuiltinOp::ToString => Ok(IrValue::Str(str_arg(0))),
        BuiltinOp::ToBoolean => Ok(IrValue::Bool(args.first().is_some_and(is_truthy))),
    }
}

pub(super) fn utf16_index_str(s: &str, idx: i32) -> IrValue {
    if idx < 0 {
        return IrValue::Null;
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let Some(&unit) = units.get(idx as usize) else {
        return IrValue::Null;
    };
    IrValue::Str(String::from_utf16_lossy(&[unit]))
}

#[allow(clippy::float_cmp)]
pub(super) fn values_equal(a: &IrValue, b: &IrValue) -> bool {
    match (a, b) {
        (IrValue::I32(x), IrValue::F64(y)) => f64::from(*x) == *y,
        (IrValue::F64(x), IrValue::I32(y)) => *x == f64::from(*y),
        (IrValue::I32(x), IrValue::I64(y)) => i64::from(*x) == *y,
        (IrValue::I64(x), IrValue::I32(y)) => *x == i64::from(*y),
        (IrValue::I64(x), IrValue::F64(y)) => (*x as f64) == *y,
        (IrValue::F64(x), IrValue::I64(y)) => *x == (*y as f64),
        _ => a == b,
    }
}

fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}
