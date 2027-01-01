#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;
use wcm_dev::checks::{
    ClientConfigOptions, check_client_config, check_publication, check_workspace, run_smoke_command,
};
use wcm_dev::install::{
    InstallOptions, UninstallOptions, install_client, rollback_client, uninstall_client,
};

fn print_json<T: Serialize>(value: &T) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(rendered) => {
            println!("{rendered}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("encode JSON result: {err}");
            ExitCode::from(2)
        }
    }
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .filter(|value| !value.trim().is_empty() && !value.starts_with("--") && *value != "-h")
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_smoke_run(args: &[String]) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let mut root = None;
    let mut idx = 0;
    if args.first().is_some_and(|arg| arg == "--root") {
        root = Some(PathBuf::from(next_arg(args, &mut idx, "--root")?));
        idx += 1;
    }
    let smoke_args = match args.get(idx).map(String::as_str) {
        None => vec!["core".to_owned()],
        Some("--root") => return Err("duplicate --root for smoke-run".into()),
        Some("--") if idx + 1 == args.len() => return Err("missing smoke command after --".into()),
        Some("--") => args[idx + 1..].to_vec(),
        Some(_) => args[idx..].to_vec(),
    };
    Ok((root, smoke_args))
}

fn print_usage() {
    eprintln!("usage:");
    eprintln!("  windows-control-dev install-client [--root <dir>] [--apply] [--profile <profile>] [--config-path <path>] [--entrypoint-path <path>] [--backup-dir <dir>]");
    eprintln!("  windows-control-dev uninstall-client [--root <dir>] [--apply] [--config-path <path>] [--backup-dir <dir>]");
    eprintln!("  windows-control-dev rollback-client --backup-path <path> --config-path <path>");
    eprintln!("  windows-control-dev workspace-check [--root <dir>]");
    eprintln!("  windows-control-dev publication-check [--root <dir>]");
    eprintln!("  windows-control-dev client-config-check [--root <dir>] [--client <auto|codex>] [--config-path <path>] [--entrypoint-path <path>] [--expected-profile <profile>] [--strict]");
    eprintln!(
        "  windows-control-dev smoke-run [--root <dir>] [[--] <smoke-args...>] (default: core)"
    );
}

fn run() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::from(2);
    };
    let rest = &args[1..];

    match command {
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "install-client" => {
            let mut opts = InstallOptions::default();
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--" => {}
                    "--apply" | "--Apply" => opts.apply = true,
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => opts.root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--profile" | "--Profile" => match next_arg(rest, &mut idx, "--profile") {
                        Ok(v) => opts.profile = Some(v),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--config-path" | "--ConfigPath" => {
                        match next_arg(rest, &mut idx, "--config-path") {
                            Ok(v) => opts.config_path = Some(PathBuf::from(v)),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--entrypoint-path" | "--server-path" | "--ServerPath" => {
                        match next_arg(rest, &mut idx, "--entrypoint-path") {
                            Ok(v) => opts.entrypoint_path = Some(PathBuf::from(v)),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--backup-dir" => match next_arg(rest, &mut idx, "--backup-dir") {
                        Ok(v) => opts.backup_dir = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for install-client: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match install_client(opts) {
                Ok(res) => print_json(&res),
                Err(err) => {
                    eprintln!("install-client: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "uninstall-client" => {
            let mut opts = UninstallOptions::default();
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--" => {}
                    "--apply" | "--Apply" => opts.apply = true,
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => opts.root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--config-path" | "--ConfigPath" => {
                        match next_arg(rest, &mut idx, "--config-path") {
                            Ok(v) => opts.config_path = Some(PathBuf::from(v)),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--backup-dir" => match next_arg(rest, &mut idx, "--backup-dir") {
                        Ok(v) => opts.backup_dir = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for uninstall-client: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match uninstall_client(opts) {
                Ok(res) => print_json(&res),
                Err(err) => {
                    eprintln!("uninstall-client: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "rollback-client" => {
            let mut backup_path: Option<PathBuf> = None;
            let mut config_path: Option<PathBuf> = None;
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--backup-path" => match next_arg(rest, &mut idx, "--backup-path") {
                        Ok(v) => backup_path = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--config-path" => match next_arg(rest, &mut idx, "--config-path") {
                        Ok(v) => config_path = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for rollback-client: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            let (Some(backup), Some(config)) = (backup_path, config_path) else {
                eprintln!("rollback-client requires --backup-path and --config-path");
                return ExitCode::from(2);
            };
            match rollback_client(&backup, &config) {
                Ok(res) => print_json(&res),
                Err(err) => {
                    eprintln!("rollback-client: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "workspace-check" => {
            let mut root: Option<PathBuf> = None;
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for workspace-check: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            let res = check_workspace(root.as_deref());
            let code = print_json(&res);
            if code != ExitCode::SUCCESS {
                return code;
            }
            if res.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "publication-check" => {
            let mut root: Option<PathBuf> = None;
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for publication-check: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            let res = check_publication(root.as_deref());
            let code = print_json(&res);
            if code != ExitCode::SUCCESS {
                return code;
            }
            if res.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "client-config-check" => {
            let mut opts = ClientConfigOptions::default();
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--" => {}
                    "--strict" | "--Strict" => opts.strict = true,
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => opts.root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--client" | "--Client" => match next_arg(rest, &mut idx, "--client").and_then(|value| value.parse()) {
                        Ok(client) => opts.client = client,
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--config-path" | "--ConfigPath" => {
                        match next_arg(rest, &mut idx, "--config-path") {
                            Ok(v) => opts.config_path = Some(PathBuf::from(v)),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--entrypoint-path" | "--server-path" | "--ServerPath" => {
                        match next_arg(rest, &mut idx, "--entrypoint-path") {
                            Ok(v) => opts.entrypoint_path = Some(PathBuf::from(v)),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--expected-profile" | "--ExpectedProfile" => {
                        match next_arg(rest, &mut idx, "--expected-profile") {
                            Ok(v) => opts.expected_profile = Some(v),
                            Err(e) => {
                                eprintln!("{e}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    other => {
                        eprintln!("unknown argument for client-config-check: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            let strict = opts.strict;
            let res = check_client_config(opts);
            let code = print_json(&res);
            if code != ExitCode::SUCCESS {
                return code;
            }
            if strict && !res.ok {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        "smoke-run" => {
            let (root, smoke_args) = match parse_smoke_run(rest) {
                Ok(parsed) => parsed,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(2);
                }
            };
            match run_smoke_command(root.as_deref(), &smoke_args) {
                Ok(0) => ExitCode::SUCCESS,
                Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
                Err(err) => {
                    eprintln!("smoke-run: {err}");
                    ExitCode::from(1)
                }
            }
        }
        other => {
            eprintln!("unknown command: {other}");
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_run_defaults_to_core_only_without_an_explicit_separator() {
        assert_eq!(parse_smoke_run(&[]).unwrap(), (None, vec!["core".into()]));
        let root = ["--root", "project dir"].map(str::to_owned);
        assert_eq!(
            parse_smoke_run(&root).unwrap(),
            (Some("project dir".into()), vec!["core".into()])
        );
        assert!(parse_smoke_run(&["--".into()]).is_err());
        assert!(parse_smoke_run(&["--root", "dir", "--"].map(str::to_owned)).is_err());
    }

    #[test]
    fn smoke_run_forwards_everything_after_a_separator_or_command_verbatim() {
        let args = ["--", "--root", "child"].map(str::to_owned);
        assert_eq!(parse_smoke_run(&args).unwrap(), (None, args[1..].to_vec()));
        for separator in [false, true] {
            let mut args = vec!["--root".to_owned(), "wrapper".to_owned()];
            if separator {
                args.push("--".to_owned());
            }
            let child = ["install-rollback", "--root", "child dir", "--"].map(str::to_owned);
            args.extend_from_slice(&child);
            let (root, forwarded) = parse_smoke_run(&args).unwrap();
            assert_eq!(root, Some("wrapper".into()));
            assert_eq!(forwarded, child);
        }
    }

    #[test]
    fn smoke_run_rejects_duplicate_and_incomplete_wrapper_roots() {
        assert!(parse_smoke_run(&["--root".into()]).is_err());
        let duplicate = ["--root", "first", "--root", "last", "help"].map(str::to_owned);
        assert!(parse_smoke_run(&duplicate).is_err());
        for value in ["--", "-h", "--help", " "] {
            assert!(parse_smoke_run(&["--root", value].map(str::to_owned)).is_err());
        }
    }

    #[test]
    fn explicit_config_path_requires_a_value_before_the_next_option() {
        for value in [
            None,
            Some(""),
            Some(" \t"),
            Some("--apply"),
            Some("--ConfigPath"),
            Some("-h"),
            Some("--"),
        ] {
            let mut args = vec!["--config-path".to_owned()];
            if let Some(value) = value {
                args.push(value.to_owned());
            }
            let mut idx = 0;
            assert_eq!(
                next_arg(&args, &mut idx, "--config-path").unwrap_err(),
                "missing value for --config-path"
            );
        }
    }

    #[test]
    fn client_option_accepts_only_documented_clients_before_config_checks() {
        use wcm_dev::checks::ConfigClient;

        assert_eq!(ClientConfigOptions::default().client, ConfigClient::Auto);
        for (value, expected) in [("auto", ConfigClient::Auto), ("AUTO", ConfigClient::Auto),
            ("codex", ConfigClient::Codex), ("CoDeX", ConfigClient::Codex)] {
            let args = ["--client", value, "--strict"].map(str::to_owned);
            let mut idx = 0;
            let client = next_arg(&args, &mut idx, "--client").and_then(|value| value.parse());
            assert_eq!(client, Ok(expected));
            assert_eq!(args[idx + 1], "--strict");
        }
        for value in ["codez", "claude", "", " ", " auto", "codex ", "--strict"] {
            let args = ["--client", value].map(str::to_owned);
            let mut idx = 0;
            let client = next_arg(&args, &mut idx, "--client")
                .and_then(|value| value.parse::<ConfigClient>());
            assert!(client.is_err(), "{value:?}");
        }
        assert!("".parse::<ConfigClient>().is_err());
        assert!(" \t".parse::<ConfigClient>().is_err());
    }

    #[test]
    fn paths_are_preserved_and_following_flags_remain_separate() {
        for path in [r"C:\User Data\client.json", r".\--config.json", "  client.json"] {
            let args = ["--ConfigPath", path, "--Apply"].map(str::to_owned);
            let mut idx = 0;
            assert_eq!(next_arg(&args, &mut idx, "--config-path").unwrap(), path);
            assert_eq!(args[idx + 1], "--Apply");
        }
    }
}
