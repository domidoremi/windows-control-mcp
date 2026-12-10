use serde_json::{Map, Value};

use crate::client_entry::SERVER_NAME;
pub fn parse_codex_toml_entry(text: &str) -> Result<Option<Map<String, Value>>, String> {
    let mut entry = Map::new();
    let mut env_map = Map::new();
    let mut has_entry = false;

    #[derive(Clone, Copy)]
    enum Section {
        None,
        Root,
        Env,
    }

    let mut current = Section::None;
    for (line_idx, raw_line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let stripped = strip_toml_comment(raw_line).trim();
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            let header = &stripped[1..stripped.len() - 1];
            let parts = parse_toml_table_path(header)?;
            current = Section::None;
            if parts.len() >= 2 && parts[0] == "mcp_servers" && parts[1] == SERVER_NAME {
                has_entry = true;
                if parts.len() == 2 {
                    current = Section::Root;
                } else if parts.len() == 3 && parts[2] == "env" {
                    current = Section::Env;
                }
            }
            continue;
        }
        if matches!(current, Section::None) {
            continue;
        }
        let Some((key, value_text)) = stripped.split_once('=') else {
            return Err(format!("Unsupported TOML assignment at line {}", line_idx + 1));
        };
        let key_trimmed = key.trim();
        if key_trimmed.is_empty() {
            return Err(format!("Empty TOML key at line {}", line_idx + 1));
        }
        let value = parse_toml_value(value_text)?;
        match current {
            Section::Root => {
                entry.insert(key_trimmed.to_owned(), value);
            }
            Section::Env => {
                env_map.insert(key_trimmed.to_owned(), value);
            }
            Section::None => {}
        }
    }

    if !has_entry {
        return Ok(None);
    }
    entry.insert("env".to_owned(), Value::Object(env_map));
    Ok(Some(entry))
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            continue;
        }
        if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_toml_string(raw: &str) -> String {
    let text = raw.trim();
    if text.len() >= 2
        && ((text.starts_with('\'') && text.ends_with('\''))
            || (text.starts_with('"') && text.ends_with('"')))
    {
        let body = &text[1..text.len() - 1];
        if text.starts_with('\'') {
            return body.to_owned();
        }
        return body.replace("\\\"", "\"").replace("\\\\", "\\");
    }
    text.to_owned()
}

fn split_toml_list(raw: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == ',' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                items.push(trimmed.to_owned());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if quote.is_some() {
        return Err("Unterminated TOML string in array value.".to_owned());
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        items.push(trimmed.to_owned());
    }
    Ok(items)
}

fn parse_toml_value(raw: &str) -> Result<Value, String> {
    let text = strip_toml_comment(raw).trim();
    if text.starts_with('[') && text.ends_with(']') {
        let parts = split_toml_list(&text[1..text.len() - 1])?;
        let mut arr = Vec::with_capacity(parts.len());
        for part in parts {
            arr.push(parse_toml_value(&part)?);
        }
        return Ok(Value::Array(arr));
    }
    if text == "true" {
        return Ok(Value::Bool(true));
    }
    if text == "false" {
        return Ok(Value::Bool(false));
    }
    Ok(Value::String(parse_toml_string(text)))
}

fn parse_toml_table_path(raw: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in raw.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q && !(q == '"' && escaped) {
                quote = None;
            }
            escaped = ch == '\\' && !escaped;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch == '.' {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                parts.push(parse_toml_string(trimmed));
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if quote.is_some() {
        return Err("Unterminated TOML table path string.".to_owned());
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        parts.push(parse_toml_string(trimmed));
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_codex_toml_entry_handles_comments_quotes_and_missing_section() {
        let missing = "[mcp_servers.other]\ncommand = \"foo\"\n";
        assert!(parse_codex_toml_entry(missing).unwrap().is_none());

        let with_comments = r#"
# Leading comment
[mcp_servers.windows-control-mcp]
command = "C:\\tools\\windows-control-mcp.exe" # trailing comment
args = ["--stdio", "--flag=a#b"]
[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto"
"#;
        let entry = parse_codex_toml_entry(with_comments).unwrap().unwrap();
        assert_eq!(
            entry.get("command").and_then(Value::as_str),
            Some("C:\\tools\\windows-control-mcp.exe")
        );
        let args = entry.get("args").and_then(Value::as_array).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args[1].as_str(), Some("--flag=a#b"));
        assert_eq!(
            entry
                .get("env")
                .and_then(Value::as_object)
                .and_then(|e| e.get("WINDOWS_CONTROL_MCP_PROFILE"))
                .and_then(Value::as_str),
            Some("desktop-auto")
        );
    }
}
