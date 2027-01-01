#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use wcm_smoke::charmap_suite::{CharmapScenario, run_charmap_scenario};
use wcm_smoke::fixture_window::run_fixture_window;
use wcm_smoke::handshake::run_handshake_smoke;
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

#[derive(Debug, Default)]
struct SmokeOptions {
    core: CoreSmokeOptions,
    scenario: Option<CharmapScenario>,
    budget_ms: Option<u64>,
    title: Option<String>,
}

fn parse_options(
    command: &str,
    mut args: impl Iterator<Item = String>,
) -> Result<SmokeOptions, String> {
    let mut opts = SmokeOptions::default();
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .filter(|v| !v.trim().is_empty() && !v.starts_with("--") && v != "-h")
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match (command, flag.as_str()) {
            (
                "core" | "handshake" | "install-rollback" | "win32-fixture" | "charmap"
                | "agent-lifecycle",
                "--root",
            ) if opts.core.root.is_none() => {
                opts.core.root = Some(PathBuf::from(value()?));
            }
            ("core" | "handshake" | "win32-fixture" | "charmap", "--server-bin")
                if opts.core.server_bin.is_none() =>
            {
                opts.core.server_bin = Some(PathBuf::from(value()?));
            }
            ("charmap", "--scenario") if opts.scenario.is_none() => {
                opts.scenario = Some(CharmapScenario::parse(&value()?)?);
            }
            ("win32-fixture", "--uia-search-ms") if opts.budget_ms.is_none() => {
                let ms = value()?
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| (50..=5000).contains(ms))
                    .ok_or("--uia-search-ms requires an integer from 50 to 5000")?;
                opts.budget_ms = Some(ms);
            }
            ("fixture-window", "--title") if opts.title.is_none() => opts.title = Some(value()?),
            _ => {
                return Err(format!(
                    "unknown or duplicate argument for {command}: {flag}"
                ));
            }
        }
    }
    if command == "charmap" && opts.core.server_bin.is_none() {
        return Err("charmap requires --server-bin pointing to an already built server".into());
    }
    if command == "handshake" && opts.core.server_bin.is_none() {
        return Err("handshake requires --server-bin pointing to an already built server".into());
    }
    Ok(opts)
}

fn print_usage() {
    eprintln!("usage:");
    eprintln!("  windows-control-smoke core [--root <dir>] [--server-bin <path>]");
    eprintln!("  windows-control-smoke handshake [--root <dir>] --server-bin <path>");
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
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print_usage();
        return ExitCode::from(2);
    };
    let command = command.as_str();
    if matches!(command, "-h" | "--help" | "help") {
        print_usage();
        return ExitCode::SUCCESS;
    }
    let opts = match parse_options(command, args) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        "core" => run_core_smoke(opts.core),
        "handshake" => run_handshake_smoke(opts.core),
        "install-rollback" => run_install_rollback_smoke(opts.core.root.as_deref()),
        "agent-lifecycle" => run_agent_lifecycle_smoke(opts.core.root.as_deref()),
        "win32-fixture" => match opts.budget_ms {
            Some(ms) => run_win32_fixture_with_budget(opts.core, ms),
            None => run_win32_fixture_smoke(opts.core),
        },
        "charmap" => run_charmap_scenario(opts.core, opts.scenario.unwrap_or_default()),
        "fixture-window" => {
            let title = opts
                .title
                .as_deref()
                .unwrap_or("Windows Control MCP Rust Smoke");
            return match run_fixture_window(title) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    println!("FIXTURE_FAILED:{err}");
                    eprintln!("fixture-window: {err}");
                    ExitCode::from(1)
                }
            };
        }
        other => {
            eprintln!("unknown smoke command: {other}");
            print_usage();
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(report) => print_json(&report),
        Err(err) => {
            eprintln!("smoke {command}: {err}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(command: &str, args: &[&str]) -> Result<SmokeOptions, String> {
        parse_options(command, args.iter().copied().map(String::from))
    }

    #[test]
    fn handshake_cli_requires_one_explicit_binary_without_other_suite_options() {
        assert!(
            parse("handshake", &[])
                .unwrap_err()
                .contains("--server-bin")
        );
        let options = parse("handshake", &["--server-bin", "C:/a server/native.exe"]).unwrap();
        assert_eq!(
            options.core.server_bin,
            Some(PathBuf::from("C:/a server/native.exe"))
        );
        for args in [
            vec!["--server-bin"],
            vec!["--server-bin", " "],
            vec!["--server-bin", "a.exe", "--server-bin", "b.exe"],
            vec!["--server-bin", "a.exe", "--scenario", "full"],
            vec!["--server-bin", "a.exe", "--uia-search-ms", "100"],
        ] {
            assert!(parse("handshake", &args).is_err());
        }
    }

    #[test]
    fn charmap_cli_preserves_full_default_and_selects_one_explicit_scenario() {
        let args = [
            "--server-bin",
            "C:/a server/native.exe",
            "--root",
            "C:/a root",
        ];
        let options = parse("charmap", &args).unwrap();
        assert_eq!(options.scenario.unwrap_or_default(), CharmapScenario::Full);
        assert_eq!(
            options.core.server_bin,
            Some(PathBuf::from("C:/a server/native.exe"))
        );
        assert_eq!(options.core.root, Some(PathBuf::from("C:/a root")));
        for value in ["full", "capture-wake", "semantic", "background"] {
            let mut selected = args.to_vec();
            selected.extend(["--scenario", value]);
            assert_eq!(
                parse("charmap", &selected)
                    .unwrap()
                    .scenario
                    .unwrap()
                    .as_str(),
                value
            );
        }
    }

    #[test]
    fn charmap_cli_rejects_a_second_scenario_instead_of_expanding_the_run() {
        let args = [
            "--server-bin",
            "demo.exe",
            "--scenario",
            "semantic",
            "--scenario",
            "full",
        ];
        assert!(parse("charmap", &args).unwrap_err().contains("--scenario"));
    }

    #[test]
    fn charmap_cli_does_not_swallow_a_scenario_flag_as_a_root() {
        let args = ["--server-bin", "demo.exe", "--root", "--scenario"];
        assert_eq!(
            parse("charmap", &args).unwrap_err(),
            "missing value for --root"
        );
    }

    #[test]
    fn charmap_cli_rejects_unknown_or_incomplete_selection_before_launch() {
        assert!(parse("charmap", &[]).unwrap_err().contains("--server-bin"));
        for args in [
            vec!["--scenario"],
            vec!["--scenario", "invalid"],
            vec!["--scenario", ""],
            vec!["--scenario", "background", "--unexpected"],
        ] {
            let mut selected = vec!["--server-bin", "demo.exe"];
            selected.extend(args);
            assert!(parse("charmap", &selected).is_err());
        }
    }

    #[test]
    fn fixture_budget_requires_one_bounded_integer() {
        assert!(parse("win32-fixture", &[]).unwrap().budget_ms.is_none());
        for ms in [50, 500, 5000] {
            let opts = parse("win32-fixture", &["--uia-search-ms", &ms.to_string()]).unwrap();
            assert_eq!(opts.budget_ms, Some(ms));
        }
        for value in ["49", "5001", "0.5", "-1", "18446744073709551616"] {
            assert!(parse("win32-fixture", &["--uia-search-ms", value]).is_err());
        }
        assert!(parse("win32-fixture", &["--root", "--uia-search-ms"]).is_err());
    }

    #[test]
    fn single_value_options_reject_missing_blank_and_duplicate_arguments() {
        for (command, flag, value) in [
            ("install-rollback", "--root", "C:/a root"),
            ("agent-lifecycle", "--root", "C:/a root"),
            ("core", "--server-bin", "a server.exe"),
            ("win32-fixture", "--uia-search-ms", "50"),
            ("fixture-window", "--title", " 标题 "),
        ] {
            assert!(parse(command, &[flag, value]).is_ok());
            assert!(parse(command, &[flag, value, flag, value]).is_err());
            assert!(parse(command, &[flag]).is_err());
            for invalid in ["", " \t", "--root", "--", "-h"] {
                assert_eq!(
                    parse(command, &[flag, invalid]).unwrap_err(),
                    format!("missing value for {flag}")
                );
            }
        }
        assert_eq!(
            parse("fixture-window", &["--title", " 标题 "])
                .unwrap()
                .title
                .as_deref(),
            Some(" 标题 ")
        );
    }

    #[test]
    fn options_are_scoped_to_their_commands() {
        for (command, flag) in [
            ("core", "--scenario"),
            ("install-rollback", "--server-bin"),
            ("agent-lifecycle", "--title"),
            ("fixture-window", "--root"),
            ("win32-fixture", "--scenario"),
        ] {
            assert!(parse(command, &[flag, "full"]).is_err());
        }
    }
}
