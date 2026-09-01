//! XML ↔ JSON 互转。
//!
//! 映射约定（两个方向共用，保证往返一致）：
//! - 元素 → 对象；同名兄弟元素 → 数组；元素顺序即键序。
//! - 属性 → `@name` 键；元素自身文本 → `#text` 键。
//! - 元素既无属性也无子元素时直接取文本值；空元素 → `null`。
//! - 顶层对象的唯一键即根元素名；多键或非对象则包一层 `<root>`。
//! - 值一律按字符串保留，不猜数字/布尔，避免 `007`、`1e5` 这类值被改写。
//! - 注释、处理指令与 DOCTYPE 不进 JSON（JSON 无处安放），XML→JSON 时丢弃。

use crate::error::{AppError, AppResult};
use crate::xml::{
    self, escape_attr, escape_text, parse_document, render_element, Element, Node, TEXT_KEY,
};
use serde_json::{Map, Value};

const ATTR_PREFIX: &str = "@";

// —— XML → JSON ——

/// 同名子元素合并成数组，保持首次出现的顺序。
fn element_to_value(e: &Element) -> Value {
    let text = e.text();
    let children: Vec<&Element> = e.child_elements().collect();
    if e.attrs.is_empty() && children.is_empty() {
        return if text.is_empty() {
            Value::Null
        } else {
            Value::String(text)
        };
    }
    let mut map = Map::new();
    for (k, v) in &e.attrs {
        map.insert(
            format!("{ATTR_PREFIX}{k}"),
            Value::String(xml::decode_entities(v)),
        );
    }
    let mut names: Vec<&str> = Vec::new();
    for c in &children {
        if !names.contains(&c.name.as_str()) {
            names.push(&c.name);
        }
    }
    for name in names {
        let group: Vec<&&Element> = children.iter().filter(|c| c.name == name).collect();
        let value = if group.len() == 1 {
            element_to_value(group[0])
        } else {
            Value::Array(group.iter().map(|c| element_to_value(c)).collect())
        };
        map.insert(name.to_string(), value);
    }
    if !text.is_empty() {
        map.insert(TEXT_KEY.to_string(), Value::String(text));
    }
    Value::Object(map)
}

pub fn xml_to_json(input: String, indent: u8) -> AppResult<String> {
    let doc = parse_document(&input)?;
    let root = doc.root();
    let mut map = Map::new();
    map.insert(root.name.clone(), element_to_value(root));
    let pad = " ".repeat((indent as usize).clamp(1, 8));
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(pad.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    serde::Serialize::serialize(&Value::Object(map), &mut ser).expect("Value 序列化不会失败");
    Ok(String::from_utf8(buf).expect("serde_json 输出始终是 UTF-8"))
}

// —— JSON → XML ——

/// XML 名字：首字符为字母或 `_`/`:`，其余可含数字与 `- . :`。
fn valid_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == ':' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn scalar_text(v: &Value) -> AppResult<String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Null => Ok(String::new()),
        _ => Err(AppError::Invalid("属性值与 #text 必须是标量".to_string())),
    }
}

/// 键 `k` 与值 `v` 展开为若干同名元素（数组即重复元素）。
fn key_to_nodes(k: &str, v: &Value) -> AppResult<Vec<Node>> {
    if !valid_name(k) {
        return Err(AppError::Invalid(format!(
            "键 \"{k}\" 不是合法的 XML 元素名"
        )));
    }
    match v {
        Value::Array(items) => {
            let mut out = Vec::new();
            for it in items {
                out.extend(key_to_nodes(k, it)?);
            }
            Ok(out)
        }
        _ => {
            let mut el = Element::new(k);
            fill_element(&mut el, v)?;
            Ok(vec![Node::Element(el)])
        }
    }
}

fn fill_element(el: &mut Element, v: &Value) -> AppResult<()> {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if let Some(attr) = k.strip_prefix(ATTR_PREFIX) {
                    if !valid_name(attr) {
                        return Err(AppError::Invalid(format!(
                            "键 \"{k}\" 不是合法的 XML 属性名"
                        )));
                    }
                    el.attrs
                        .push((attr.to_string(), escape_attr(&scalar_text(val)?)));
                } else if k == TEXT_KEY {
                    el.children
                        .push(Node::Text(escape_text(&scalar_text(val)?)));
                } else {
                    el.children.extend(key_to_nodes(k, val)?);
                }
            }
        }
        // 顶层数组：无键名可用，逐项包 <item>。
        Value::Array(items) => {
            for it in items {
                el.children.extend(key_to_nodes("item", it)?);
            }
        }
        Value::Null => {}
        _ => el.children.push(Node::Text(escape_text(&scalar_text(v)?))),
    }
    Ok(())
}

pub fn json_to_xml(input: String, indent: u8) -> AppResult<String> {
    if input.trim().is_empty() {
        return Err(AppError::Empty);
    }
    let value: Value = serde_json::from_str(&input)
        .map_err(|e| AppError::Invalid(format!("第 {} 行第 {} 列: {e}", e.line(), e.column())))?;
    // 唯一键且值不是数组时，该键即根元素名；否则包一层 <root> 保证单根。
    let root = match &value {
        Value::Object(map) if map.len() == 1 && !map.values().next().unwrap().is_array() => {
            let (name, val) = map.iter().next().unwrap();
            if !valid_name(name) {
                return Err(AppError::Invalid(format!(
                    "键 \"{name}\" 不是合法的 XML 元素名"
                )));
            }
            let mut el = Element::new(name.clone());
            fill_element(&mut el, val)?;
            el
        }
        _ => {
            let mut el = Element::new("root");
            fill_element(&mut el, &value)?;
            el
        }
    };
    Ok(render_element(&root, indent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_json_attrs_children_text() {
        let out = xml_to_json(r#"<book id="1"><title>A</title>note</book>"#.into(), 2).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"book":{"@id":"1","title":"A","#text":"note"}})
        );
    }

    #[test]
    fn to_json_repeated_elements_become_array() {
        let out = xml_to_json("<a><b>1</b><b>2</b><c>3</c></a>".into(), 2).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v, serde_json::json!({"a":{"b":["1","2"],"c":"3"}}));
    }

    #[test]
    fn to_json_empty_element_is_null() {
        let out = xml_to_json("<a><b/></a>".into(), 2).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v, serde_json::json!({"a":{"b":null}}));
    }

    #[test]
    fn to_json_decodes_entities_and_cdata() {
        let out = xml_to_json("<a><b>x &amp; y</b><c><![CDATA[<z>]]></c></a>".into(), 2).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v, serde_json::json!({"a":{"b":"x & y","c":"<z>"}}));
    }

    #[test]
    fn to_json_drops_comments_and_prolog() {
        let out = xml_to_json("<?xml version=\"1.0\"?><a><!--x--><b>1</b></a>".into(), 2).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v, serde_json::json!({"a":{"b":"1"}}));
    }

    #[test]
    fn to_xml_object_root() {
        let out = json_to_xml(r#"{"book":{"@id":"1","title":"A"}}"#.into(), 2).unwrap();
        assert_eq!(out, "<book id=\"1\">\n  <title>A</title>\n</book>");
    }

    #[test]
    fn to_xml_array_becomes_repeated_elements() {
        let out = json_to_xml(r#"{"a":{"b":["1","2"]}}"#.into(), 2).unwrap();
        assert_eq!(out, "<a>\n  <b>1</b>\n  <b>2</b>\n</a>");
    }

    #[test]
    fn to_xml_wraps_multi_key_and_top_array() {
        let out = json_to_xml(r#"{"a":1,"b":2}"#.into(), 2).unwrap();
        assert_eq!(out, "<root>\n  <a>1</a>\n  <b>2</b>\n</root>");
        let out = json_to_xml(r#"[1,2]"#.into(), 2).unwrap();
        assert_eq!(out, "<root>\n  <item>1</item>\n  <item>2</item>\n</root>");
    }

    #[test]
    fn to_xml_escapes_and_handles_null() {
        let out = json_to_xml(r#"{"a":{"b":"x < y & z","c":null}}"#.into(), 2).unwrap();
        assert_eq!(out, "<a>\n  <b>x &lt; y &amp; z</b>\n  <c/>\n</a>");
    }

    #[test]
    fn to_xml_rejects_invalid_name() {
        let err = json_to_xml(r#"{"a b":1}"#.into(), 2)
            .unwrap_err()
            .to_string();
        assert!(err.contains("不是合法的 XML 元素名"), "{err}");
    }

    #[test]
    fn round_trip_keeps_shape() {
        let src = r#"<catalog site="x"><book id="1"><title>A</title></book><book id="2"><title>B</title></book></catalog>"#;
        let json = xml_to_json(src.into(), 2).unwrap();
        let back = json_to_xml(json, 2).unwrap();
        assert_eq!(xml::xml_minify(back).unwrap(), src);
    }
}
