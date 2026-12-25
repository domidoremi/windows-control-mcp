use serde::Deserialize;
use serde_json::{Map, Value};

use crate::client_entry::SERVER_NAME;

#[derive(Deserialize)]
struct CodexConfig {
    #[serde(default)]
    mcp_servers: Map<String, Value>,
}

pub fn parse_codex_toml_entry(text: &str) -> Result<Option<Map<String, Value>>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut config = toml::from_str::<CodexConfig>(text).map_err(|err| {
        // The parser's Display includes source lines that can contain private settings.
        match err.span() {
            Some(span) => {
                let line = text.bytes().take(span.start).filter(|&b| b == b'\n').count() + 1;
                format!("Invalid Codex TOML at line {line}.")
            }
            None => "Invalid Codex TOML.".to_owned(),
        }
    })?;
    let Some(server) = config.mcp_servers.remove(SERVER_NAME) else {
        return Ok(None);
    };
    let Value::Object(mut entry) = server else {
        return Err(format!("mcp_servers.{SERVER_NAME} must be a table."));
    };
    let env = entry
        .entry("env")
        .or_insert_with(|| Value::Object(Map::new()));
    if !env.is_object() {
        return Err(format!("mcp_servers.{SERVER_NAME}.env must be a table."));
    }
    Ok(Some(entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_codex_toml_entry_preserves_inline_env_and_multiline_args() {
        let text = r#"[mcp_servers."windows-control-mcp"]
command = 'C:\tools\mcp.exe'
args = [
    'run', # command
    "--flag=\"a#b,c\"",
]
env = { WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto", EXTRA = 'a#b' }
[mcp_servers.other]
env = { WINDOWS_CONTROL_MCP_PROFILE = 'manual' }
"#;
        let entry = parse_codex_toml_entry(&format!("\u{feff}{text}"))
            .unwrap()
            .unwrap();
        assert_eq!(entry["command"], r"C:\tools\mcp.exe");
        assert_eq!(entry["args"], serde_json::json!(["run", "--flag=\"a#b,c\""]));
        assert_eq!(entry["env"]["WINDOWS_CONTROL_MCP_PROFILE"], "desktop-auto");
        assert_eq!(entry["env"]["EXTRA"], "a#b");
    }

    #[test]
    fn parse_codex_toml_entry_distinguishes_missing_env_from_invalid_tables() {
        let section = "[mcp_servers.windows-control-mcp]";
        let entry = parse_codex_toml_entry(section).unwrap().unwrap();
        assert_eq!(entry["env"], serde_json::json!({}));
        assert!(parse_codex_toml_entry(&format!("{section}\nenv = []")).is_err());
        assert!(parse_codex_toml_entry("mcp_servers.windows-control-mcp = 1").is_err());
    }

    #[test]
    fn parse_codex_toml_entry_reports_invalid_syntax_without_config_contents() {
        let text = "[mcp_servers.windows-control-mcp]\nenv = { EXTRA = 'private-value' !! }\n";
        let error = parse_codex_toml_entry(text).unwrap_err();
        assert!(error.contains("line 2"));
        assert!(!error.contains("private-value"));
    }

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
