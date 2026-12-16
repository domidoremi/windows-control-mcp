#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use wcm_smoke::charmap_suite::{CharmapScenario, run_charmap_scenario};
use wcm_smoke::fixture_window::run_fixture_window;
use wcm_smoke::suites::{
    CoreSmokeOptions, SmokeReport, run_agent_lifecycle_smoke, run_core_smoke,
    run_install_rollback_smoke, run_win32_fixture_smoke, run_win32_fixture_with_budget,
};

fn print_json(value: &SmokeReport) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(rendered) => {
            println!("{rendered}");
            if value.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            eprintln!("encode smoke report: {err}");
            ExitCode::from(2)
        }
    }
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn charmap_options(args: &[String]) -> Result<(CoreSmokeOptions, CharmapScenario), String> {
    let mut options = CoreSmokeOptions::default();
    let mut scenario = CharmapScenario::default();
    let mut idx = 0;
    while idx < args.len() {
        let flag = args[idx].as_str();
        if !matches!(flag, "--root" | "--server-bin" | "--scenario") {
            return Err(format!("unknown argument for charmap: {flag}"));
        }
        let value = next_arg(args, &mut idx, flag)?;
        match flag {
            "--root" => options.root = Some(PathBuf::from(value)),
            "--server-bin" => options.server_bin = Some(PathBuf::from(value)),
            _ => scenario = CharmapScenario::parse(&value)?,
        }
        idx += 1;
    }
    Ok((options, scenario))
}

fn print_usage() {
    eprintln!("usage:");
    eprintln!("  windows-control-smoke core [--root <dir>] [--server-bin <path>]");
    eprintln!("  windows-control-smoke install-rollback [--root <dir>]");
    eprintln!(
        "  windows-control-smoke win32-fixture [--root <dir>] [--server-bin <path>] [--uia-search-ms <50..5000>]"
    );
    eprintln!(
        "  windows-control-smoke charmap [--root <dir>] --server-bin <path> [--scenario full|capture-wake|semantic|background]"
    );
    eprintln!("  windows-control-smoke agent-lifecycle [--root <dir>]");
    eprintln!("  windows-control-smoke fixture-window [--title <title>]");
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
        "core" => {
            let mut opts = CoreSmokeOptions::default();
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => opts.root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--server-bin" => match next_arg(rest, &mut idx, "--server-bin") {
                        Ok(v) => opts.server_bin = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for core: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match run_core_smoke(opts) {
                Ok(report) => print_json(&report),
                Err(err) => {
                    eprintln!("smoke core: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "install-rollback" => {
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
                        eprintln!("unknown argument for install-rollback: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match run_install_rollback_smoke(root.as_deref()) {
                Ok(report) => print_json(&report),
                Err(err) => {
                    eprintln!("smoke install-rollback: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "win32-fixture" => {
            let mut opts = CoreSmokeOptions::default();
            let mut budget = None;
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--uia-search-ms" => {
                        let value = next_arg(rest, &mut idx, "--uia-search-ms");
                        let Some(ms) = value.ok().and_then(|v| v.parse::<u64>().ok()) else {
                            eprintln!("--uia-search-ms requires an integer from 50 to 5000");
                            return ExitCode::from(2);
                        };
                        budget = Some(ms);
                    }
                    "--root" => match next_arg(rest, &mut idx, "--root") {
                        Ok(v) => opts.root = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    "--server-bin" => match next_arg(rest, &mut idx, "--server-bin") {
                        Ok(v) => opts.server_bin = Some(PathBuf::from(v)),
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for win32-fixture: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            let result = match budget {
                Some(ms) => run_win32_fixture_with_budget(opts, ms),
                None => run_win32_fixture_smoke(opts),
            };
            match result {
                Ok(report) => print_json(&report),
                Err(err) => {
                    eprintln!("smoke win32-fixture: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "charmap" => {
            let (opts, scenario) = match charmap_options(rest) {
                Ok(parsed) => parsed,
                Err(error) => {
                    eprintln!("{error}");
                    return ExitCode::from(2);
                }
            };
            match run_charmap_scenario(opts, scenario) {
                Ok(report) => print_json(&report),
                Err(error) => {
                    eprintln!("smoke charmap: {error}");
                    ExitCode::from(1)
                }
            }
        }
        "agent-lifecycle" => {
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
                        eprintln!("unknown argument for agent-lifecycle: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match run_agent_lifecycle_smoke(root.as_deref()) {
                Ok(report) => print_json(&report),
                Err(err) => {
                    eprintln!("smoke agent-lifecycle: {err}");
                    ExitCode::from(1)
                }
            }
        }
        "fixture-window" => {
            let mut title = "Windows Control MCP Rust Smoke".to_owned();
            let mut idx = 0;
            while idx < rest.len() {
                match rest[idx].as_str() {
                    "--title" => match next_arg(rest, &mut idx, "--title") {
                        Ok(v) => title = v,
                        Err(e) => {
                            eprintln!("{e}");
                            return ExitCode::from(2);
                        }
                    },
                    other => {
                        eprintln!("unknown argument for fixture-window: {other}");
                        return ExitCode::from(2);
                    }
                }
                idx += 1;
            }
            match run_fixture_window(&title) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    println!("FIXTURE_FAILED:{err}");
                    eprintln!("fixture-window: {err}");
                    ExitCode::from(1)
                }
            }
        }
        other => {
            eprintln!("unknown smoke command: {other}");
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
    fn charmap_cli_preserves_full_default_and_selects_one_explicit_scenario() {
        let args = ["--server-bin", "C:/a server/native.exe", "--root", "C:/a root"]
            .map(String::from);
        let (options, scenario) = charmap_options(&args).unwrap();
        assert_eq!(scenario, CharmapScenario::Full);
        assert_eq!(options.server_bin, Some(PathBuf::from("C:/a server/native.exe")));
        assert_eq!(options.root, Some(PathBuf::from("C:/a root")));
        for value in ["capture-wake", "semantic", "background"] {
            let mut selected = args.to_vec();
            selected.extend(["--scenario".into(), value.into()]);
            assert_eq!(charmap_options(&selected).unwrap().1.as_str(), value);
        }
    }

    #[test]
    fn charmap_cli_rejects_unknown_or_incomplete_selection_before_launch() {
        for args in [
            vec!["--scenario"],
            vec!["--scenario", "invalid"],
            vec!["--scenario", ""],
            vec!["--scenario", "background", "--unexpected"],
        ] {
            assert!(charmap_options(&args.into_iter().map(String::from).collect::<Vec<_>>()).is_err());
        }
    }
}
