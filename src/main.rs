pub mod auth;
pub mod board;
pub mod catalog;
pub mod domain;
pub mod engine;
pub mod hook;
pub mod mcp;
pub mod native;
pub mod peer;
pub mod util;

#[derive(Debug, Default, PartialEq, Eq)]
struct McpCliFlags {
    data_dir: Option<String>,
    plugin_root: Option<String>,
}

fn parse_mcp_flags<I, S>(args: I) -> Result<McpCliFlags, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut flags = McpCliFlags::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let s = arg.as_ref();
        if let Some(val) = s.strip_prefix("--data-dir=") {
            flags.data_dir = Some(val.to_string());
        } else if s == "--data-dir" {
            let val = iter
                .next()
                .ok_or_else(|| "Missing value for --data-dir".to_string())?;
            flags.data_dir = Some(val.as_ref().to_string());
        } else if let Some(val) = s.strip_prefix("--plugin-root=") {
            flags.plugin_root = Some(val.to_string());
        } else if s == "--plugin-root" {
            let val = iter
                .next()
                .ok_or_else(|| "Missing value for --plugin-root".to_string())?;
            flags.plugin_root = Some(val.as_ref().to_string());
        } else {
            return Err(format!("Unknown pi-slice mcp option: {s}"));
        }
    }
    Ok(flags)
}

fn run_mcp_with_flags(raw_flags: &[String]) {
    let flags = match parse_mcp_flags(raw_flags) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };
    if let Some(dir) = flags.data_dir {
        util::set_override_data_dir(dir);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to initialize tokio runtime");
    let res = rt.block_on(mcp::server::run_mcp_server());
    // `tokio::io::stdin()` parks a blocking-pool thread on `read(0)` when stdin remains
    // open during SIGTERM/SIGINT; `run_mcp_server` has already awaited `runtime.shutdown()`.
    rt.shutdown_background();
    if let Err(err) = res {
        eprintln!("pi-slice mcp error: {err}");
        std::process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("hook") => {
            std::process::exit(hook::run_hook_stdio());
        }
        Some("sync-conversations") => {
            let flags = match parse_mcp_flags(&args[1..]) {
                Ok(f) => f,
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(2);
                }
            };
            if let Some(dir) = flags.data_dir {
                util::set_override_data_dir(dir);
            }
            let data_dir = util::resolve_plugin_data_dir();
            match hook::sync_live_conversations_cache_now_result(&data_dir) {
                Ok(count) => {
                    println!(
                        "Synced {count} conversations to live_conversations.json in {}",
                        data_dir.display()
                    );
                }
                Err(err) => {
                    eprintln!("Failed to sync live_conversations.json: {err}");
                    std::process::exit(1);
                }
            }
        }
        Some("doctor") => {
            let mut rest: Vec<String> = args[1..].to_vec();
            let json_out = rest.iter().any(|a| a == "--json");
            rest.retain(|a| a != "--json");
            let flags = match parse_mcp_flags(&rest) {
                Ok(f) => f,
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(2);
                }
            };
            if let Some(dir) = flags.data_dir {
                util::set_override_data_dir(dir);
            }
            let data_dir = util::resolve_plugin_data_dir();
            let (addr_present, token_present) = native::conversation_service::ls_env_presence();
            let probe = match native::conversation_service::list_top_level_conversations_sync_result(1) {
                Ok(list) => serde_json::json!({ "ok": true, "count": list.len() }),
                Err(err) => serde_json::json!({ "ok": false, "code": err.code() }),
            };
            let mgr = native::NativeManager::open(data_dir.clone());
            let mut report = mgr.doctor_report();
            report["version"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
            report["dataDir"] = serde_json::json!(data_dir.display().to_string());
            report["lsEnv"] = serde_json::json!({
                "addressPresent": addr_present,
                "tokenPresent": token_present,
            });
            report["probe"] = probe;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                println!("pi-slice doctor (zero-secret diagnostics)");
                println!("  version        {}", env!("CARGO_PKG_VERSION"));
                println!("  data dir       {}", data_dir.display());
                println!("  LS env         address={addr_present} token={token_present}");
                println!("  LS probe       {}", report["probe"]);
                println!("  snapshot       {}", report["snapshot"]);
                println!("  title cache    {} entries", report["titleCacheEntries"]);
                println!("  hidden         {}", report["hidden"]);
                println!("  hints          {}", report["hints"]);
                println!("  last hook evts {}", report["hooks"]["lastEventTsByType"]);
            }
        }
        Some("--version") | Some("-V") | Some("version") => {
            println!("pi-slice {}", env!("CARGO_PKG_VERSION"));
        }
        Some("--help") | Some("-h") | Some("help") => {
            println!(
                "pi-slice {} — Multi-provider pi subagent orchestrator for Antigravity\n\n\
                 Usage:\n  \
                   pi-slice [mcp] [--data-dir=<path>]              Run the async MCP stdio server (default)\n  \
                   pi-slice hook                                   Run the stateless lifecycle micro-hook\n  \
                   pi-slice sync-conversations [--data-dir=<path>] Refresh AGY conversation cache\n  \
                   pi-slice doctor [--data-dir=<path>] [--json]     Zero-secret sync diagnostics\n  \
                   pi-slice --version                              Print version",
                env!("CARGO_PKG_VERSION")
            );
        }
        None => {
            run_mcp_with_flags(&[]);
        }
        Some("mcp") => {
            run_mcp_with_flags(&args[1..]);
        }
        Some(flag) if flag.starts_with("--data-dir") || flag.starts_with("--plugin-root") => {
            run_mcp_with_flags(&args);
        }
        Some(other) => {
            eprintln!("Unknown pi-slice subcommand: {other}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parse_mcp_flags_handles_data_dir_and_plugin_root_variants() {
        let eq = parse_mcp_flags(["--data-dir=/tmp/pi-data", "--plugin-root=/tmp/pi-root"]).unwrap();
        assert_eq!(eq.data_dir.as_deref(), Some("/tmp/pi-data"));
        assert_eq!(eq.plugin_root.as_deref(), Some("/tmp/pi-root"));

        let split = parse_mcp_flags(["--data-dir", "/tmp/other"]).unwrap();
        assert_eq!(split.data_dir.as_deref(), Some("/tmp/other"));
        assert_eq!(split.plugin_root, None);

        assert!(parse_mcp_flags(["--data-dir"]).is_err());
        assert!(parse_mcp_flags(["--unknown-flag"]).is_err());
    }

    #[test]
    fn normalize_override_data_dir_ignores_empty_and_unexpanded_placeholders() {
        assert_eq!(
            util::normalize_override_data_dir(Path::new("/tmp/pi-slice-data")),
            Some(std::path::PathBuf::from("/tmp/pi-slice-data"))
        );
        assert_eq!(
            util::normalize_override_data_dir(Path::new("${PLUGIN_DATA}")),
            None
        );
        assert_eq!(util::normalize_override_data_dir(Path::new("   ")), None);
    }
}
