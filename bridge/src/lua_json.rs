//! Lua values as the JSON an HTML page sees, and back. Like FiveM: an empty table is a list and `null` is nil.

use mlua::{Lua, Result, Table, Value};
use serde_json::Value as Json;

/// As much as a page may send in one request.
const MAX_BYTES: usize = 256 * 1024;
const MAX_DEPTH: usize = 32;

fn refuse<T>(why: &str) -> Result<T> {
    Err(mlua::Error::external(format!("not sent to the page: {why}")))
}

pub fn encode(value: &Value) -> Result<String> {
    let mut out = String::new();
    write(&mut out, value, 0)?;
    Ok(out)
}

fn write(out: &mut String, value: &Value, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return refuse("tables too deep, or one that holds itself");
    }
    match value {
        Value::Nil => out.push_str("null"),
        Value::Boolean(on) => out.push_str(if *on { "true" } else { "false" }),
        Value::Integer(i) => out.push_str(&i.to_string()),
        // NaN and the infinities become null, as in JavaScript.
        Value::Number(n) => out.push_str(&Json::from(*n).to_string()),
        Value::String(s) => write_text(out, &s.to_string_lossy()),
        Value::Table(t) => write_table(out, t, depth)?,
        other => return refuse(&format!("a {}", other.type_name())),
    }
    if out.len() > MAX_BYTES {
        return refuse("more than 256 KiB");
    }
    Ok(())
}

fn write_text(out: &mut String, text: &str) {
    out.push_str(&Json::from(text).to_string());
}

fn write_table(out: &mut String, table: &Table, depth: usize) -> Result<()> {
    let len = table.raw_len();
    // Every entry takes two bytes at least.
    let entries = table.pairs::<Value, Value>().take(MAX_BYTES / 2 + 1).count();
    if len.max(entries) > MAX_BYTES / 2 {
        return refuse("more than 256 KiB");
    }
    if entries == len {
        out.push('[');
        for i in 1..=len {
            if i > 1 {
                out.push(',');
            }
            write(out, &table.raw_get(i)?, depth + 1)?;
        }
        out.push(']');
        return Ok(());
    }
    out.push('{');
    for (i, pair) in table.pairs::<Value, Value>().enumerate() {
        let (key, value) = pair?;
        if i > 0 {
            out.push(',');
        }
        match key {
            Value::String(s) => write_text(out, &s.to_string_lossy()),
            Value::Integer(n) => write_text(out, &n.to_string()),
            Value::Number(n) => write_text(out, &n.to_string()),
            other => return refuse(&format!("a {} as a key", other.type_name())),
        }
        out.push(':');
        write(out, &value, depth + 1)?;
    }
    out.push('}');
    Ok(())
}

/// Nothing at all, from a `fetch` without a body, is an empty table.
pub fn decode(lua: &Lua, text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Table(lua.create_table()?));
    }
    read(lua, serde_json::from_str(text).map_err(mlua::Error::external)?)
}

fn read(lua: &Lua, json: Json) -> Result<Value> {
    Ok(match json {
        Json::Null => Value::Nil,
        Json::Bool(on) => Value::Boolean(on),
        Json::Number(n) => match n.as_i64() {
            Some(i) => Value::Integer(i),
            None => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(list) => {
            let table = lua.create_table()?;
            for (i, item) in list.into_iter().enumerate() {
                table.raw_set(i + 1, read(lua, item)?)?;
            }
            Value::Table(table)
        }
        Json::Object(map) => {
            let table = lua.create_table()?;
            for (key, item) in map {
                table.raw_set(key, read(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(lua: &Lua, code: &str) -> Result<String> {
        encode(&lua.load(code).eval::<Value>()?)
    }

    #[test]
    fn values_reach_the_page_as_a_fivem_script_sends_them() {
        let lua = Lua::new();
        for (code, want) in [
            ("nil", "null"),
            ("{}", "[]"),
            ("{ 1, 2.5, true, 'مرحبا \"x\"\\n' }", r#"[1,2.5,true,"مرحبا \"x\"\n"]"#),
            ("{ action = 'open' }", r#"{"action":"open"}"#),
            ("{ rows = { { id = 7 } } }", r#"{"rows":[{"id":7}]}"#),
            ("{ [1] = 'a', [5] = 'b' }", r#"{"1":"a","5":"b"}"#),
            ("0 / 0", "null"),
            ("'\\255'", "\"\u{fffd}\""),
        ] {
            assert_eq!(json(&lua, code).unwrap(), want, "{code}");
        }
    }

    #[test]
    fn what_json_cannot_hold_is_an_error_and_not_a_hang() {
        let lua = Lua::new();
        for code in [
            "{ f = print }",
            "(function() local t = {} t.me = t return t end)()",
            "{ [true] = 1 }",
            "string.rep('x', 300 * 1024)",
            "(function() local t = {} for i = 1, 200000 do t[i] = 1 end return t end)()",
            "(function() local t = {} for i = 1, 200000 do t['k' .. i] = 1 end return t end)()",
        ] {
            assert!(json(&lua, code).is_err(), "{code}");
        }
    }

    #[test]
    fn a_request_reaches_the_script_as_lua_values() {
        let lua = Lua::new();
        let check = |text: &str, code: &str| {
            lua.globals().set("v", decode(&lua, text).unwrap()).unwrap();
            assert!(lua.load(code).eval::<bool>().unwrap(), "{text}: {code}");
        };
        check(r#"{"id":3,"at":[1.5,2],"name":"سعد","none":null}"#, "v.id == 3 and v.at[1] == 1.5 and v.name == 'سعد' and v.none == nil");
        check(r#"{"id":3}"#, "math.type(v.id) == 'integer'");
        check("", "type(v) == 'table' and next(v) == nil");
        check("null", "v == nil");
        for bad in ["{", "undefined", "{'a':1}", &"[".repeat(5000)] {
            assert!(decode(&lua, bad).is_err());
        }
    }
}
