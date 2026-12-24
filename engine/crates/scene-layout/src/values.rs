use cssparser::{Parser, Token};
use std::borrow::Cow;
use std::collections::BTreeMap;

// Variable expansion is bounded by output bytes, nesting and work, including cycles.
pub(super) fn resolve_vars<'a>(
    raw: &'a str,
    vars: &BTreeMap<String, String>,
) -> Option<Cow<'a, str>> {
    if !raw.contains("var(") {
        return Some(Cow::Borrowed(raw));
    }
    let mut remaining = 64;
    expand(raw, vars, &mut Vec::new(), &mut remaining).map(Cow::Owned)
}

fn expand<'a>(
    mut raw: &str,
    vars: &'a BTreeMap<String, String>,
    stack: &mut Vec<&'a str>,
    remaining: &mut usize,
) -> Option<String> {
    let mut out = String::new();
    while let Some(start) = raw.find("var(") {
        if *remaining == 0 || stack.len() >= 16 {
            return None;
        }
        *remaining -= 1;
        out.push_str(&raw[..start]);
        let args = &raw[start + 4..];
        let mut depth = 1;
        let end = args.find(|ch| {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        let inner = &args[..end];
        let (name, fallback) = inner
            .split_once(',')
            .map_or((inner, None), |(key, fb)| (key, Some(fb)));
        let resolved = vars.get_key_value(name.trim()).and_then(|(key, value)| {
            if stack.contains(&key.as_str()) || value == "initial" {
                return None;
            }
            stack.push(key);
            let result = expand(value, vars, stack, remaining);
            stack.pop();
            result
        });
        let value = match resolved {
            Some(value) => value,
            None => expand(fallback?.trim(), vars, stack, remaining)?,
        };
        if out.len() + value.len() > 16384 {
            return None;
        }
        out.push_str(&value);
        raw = &args[end + 1..];
    }
    if out.len() + raw.len() > 16384 {
        return None;
    }
    out.push_str(raw);
    Some(out)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Unit {
    Number,
    Px,
    Percent,
}

pub(super) fn math(source: &str, fs: f32, vw: f32, vh: f32) -> Option<(f32, Unit)> {
    let mut p = Parser::new(source);
    p.set_nested_block_limit(12);
    let v = expression(&mut p, fs, vw, vh, 0)?;
    p.expect_exhausted().ok()?;
    (v.0.abs() <= 1_000_000.0).then_some(v)
}

fn expression(p: &mut Parser, fs: f32, vw: f32, vh: f32, min_priority: u8) -> Option<(f32, Unit)> {
    use Unit::*;
    let (mut value, mut unit) = match p.next().ok()?.clone() {
        Token::Number { value, .. } => (value, Number),
        Token::Percentage { unit_value, .. } => (unit_value, Percent),
        Token::Dimension { value, unit, .. } => {
            let scale = match unit.to_ascii_lowercase().as_str() {
                "px" => 1.0,
                "rem" => 16.0,
                "em" => fs,
                "vw" | "dvw" | "svw" => vw / 100.0,
                "vh" | "dvh" | "svh" => vh / 100.0,
                _ => return None,
            };
            (value * scale, Px)
        }
        token @ (Token::Function(_) | Token::ParenthesisBlock) => {
            let name = if let Token::Function(f) = token {
                f.to_ascii_lowercase()
            } else {
                "calc".into()
            };
            p.parse_nested_block(|args| {
                let list = args.parse_comma_separated(|a| {
                    expression(a, fs, vw, vh, 0)
                        .ok_or_else(cssparser::ParseError::<()>::unexpected_token)
                })?;
                let &(first, kind) = list
                    .first()
                    .ok_or_else(cssparser::ParseError::unexpected_token)?;
                if list.iter().any(|(n, u)| *u != kind || !n.is_finite()) {
                    return Err(cssparser::ParseError::unexpected_token());
                }
                let n = match name.as_str() {
                    "calc" if list.len() == 1 => first,
                    "min" => list.iter().fold(first, |r, (v, _)| r.min(*v)),
                    "max" => list.iter().fold(first, |r, (v, _)| r.max(*v)),
                    "clamp" if list.len() == 3 => first.max(list[1].0.min(list[2].0)),
                    _ => return Err(cssparser::ParseError::unexpected_token()),
                };
                Ok((n, kind))
            })
            .ok()?
        }
        _ => return None,
    };
    loop {
        let state = p.state();
        let Ok(Token::Delim(op)) = p.next().cloned() else {
            p.reset(&state);
            break;
        };
        let priority = match op {
            '+' | '-' => 1,
            '*' | '/' => 2,
            _ => return None,
        };
        if priority < min_priority {
            p.reset(&state);
            break;
        }
        let (rhs, rhs_unit) = expression(p, fs, vw, vh, priority + 1)?;
        match op {
            '+' if unit == rhs_unit => value += rhs,
            '-' if unit == rhs_unit => value -= rhs,
            '*' if unit == Number || rhs_unit == Number => {
                if unit == Number {
                    unit = rhs_unit;
                }
                value *= rhs;
            }
            '/' if rhs != 0.0 && rhs_unit == Number => value /= rhs,
            _ => return None,
        }
        if !value.is_finite() {
            return None;
        }
    }
    Some((value, unit))
}
