//! Rebalance commands for post-expansion data movement.

use clap::Subcommand;

use super::get_admin_client;
use crate::exit_code::ExitCode;
use crate::output::Formatter;

#[cfg(test)]
use rc_core::admin::RebalanceCleanupWarnings;

/// Rebalance subcommands
#[derive(Subcommand, Debug)]
pub enum RebalanceCommands {
    /// Start a rebalance operation
    Start(StartArgs),

    /// Show rebalance status
    Status(StatusArgs),

    /// Stop a running rebalance operation
    Stop(StopArgs),
}

#[derive(clap::Args, Debug)]
pub struct StartArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(clap::Args, Debug)]
pub struct StatusArgs {
    /// Alias name of the server
    pub alias: String,

    /// Include capacity and operation diagnostics from the serving node.
    #[arg(long)]
    pub detail: bool,
}

#[derive(clap::Args, Debug)]
pub struct StopArgs {
    /// Alias name of the server
    pub alias: String,
}

/// Execute a rebalance subcommand
pub async fn execute(cmd: RebalanceCommands, formatter: &Formatter) -> ExitCode {
    match cmd {
        RebalanceCommands::Start(args) => execute_start(args, formatter).await,
        RebalanceCommands::Status(args) => execute_status(args, formatter).await,
        RebalanceCommands::Stop(args) => execute_stop(args, formatter).await,
    }
}

pub(super) async fn execute_start(args: StartArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(c) => c,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_rebalance("start").await, formatter)
}

pub(super) async fn execute_status(args: StatusArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(c) => c,
        Err(code) => return code,
    };
    if args.detail {
        return super::emit_v5(client.v5_rebalance_detail().await, formatter);
    }
    super::emit_v5(client.v5_rebalance("status").await, formatter)
}

pub(super) async fn execute_stop(args: StopArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(c) => c,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_rebalance("stop").await, formatter)
}

#[cfg(test)]
fn format_cleanup_warnings(warnings: &RebalanceCleanupWarnings) -> String {
    let mut details = vec![format!("{} warning(s)", warnings.count)];

    if let Some(message) = warnings
        .last_message
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        details.push(format!("last message: {message}"));
    }
    if let Some(bucket) = warnings
        .last_bucket
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        details.push(format!("bucket: {bucket}"));
    }
    if let Some(object) = warnings
        .last_object
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        details.push(format!("object: {object}"));
    }
    if let Some(at) = warnings
        .last_at
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        details.push(format!("at: {at}"));
    }

    details.join(", ")
}

#[cfg(test)]
fn style_status(status: &str, formatter: &Formatter) -> String {
    match status {
        "Started" | "running" => formatter.style_name(status),
        "Stopped" | "stopped" => formatter.theme().warning.apply_to(status).to_string(),
        "Completed" | "complete" => formatter.style_size(status),
        "idle" => formatter.style_date(status),
        _ => status.to_string(),
    }
}

#[cfg(test)]
fn format_duration(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;

    if hours > 0 {
        format!("{hours}h {minutes}m {secs}s")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;

    if bytes >= TB {
        format!("{:.2} TiB", bytes as f64 / TB as f64)
    } else if bytes >= GB {
        format!("{:.2} GiB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MiB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KiB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::OutputConfig;

    #[test]
    fn test_format_duration() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(59), "59s");
        assert_eq!(format_duration(60), "1m 0s");
        assert_eq!(format_duration(65), "1m 5s");
        assert_eq!(format_duration(3600), "1h 0m 0s");
        assert_eq!(format_duration(3661), "1h 1m 1s");
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1536), "1.50 KiB");
        assert_eq!(format_bytes(1024), "1.00 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.00 GiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 * 1024), "1.00 TiB");
    }

    #[test]
    fn test_style_status_variants_without_color() {
        let formatter = Formatter::new(OutputConfig {
            no_color: true,
            ..Default::default()
        });

        assert_eq!(style_status("Started", &formatter), "Started");
        assert_eq!(style_status("running", &formatter), "running");
        assert_eq!(style_status("Stopped", &formatter), "Stopped");
        assert_eq!(style_status("stopped", &formatter), "stopped");
        assert_eq!(style_status("Completed", &formatter), "Completed");
        assert_eq!(style_status("complete", &formatter), "complete");
        assert_eq!(style_status("idle", &formatter), "idle");
        assert_eq!(style_status("Queued", &formatter), "Queued");
    }

    #[test]
    fn test_format_cleanup_warnings() {
        let warnings = RebalanceCleanupWarnings {
            count: 2,
            last_message: Some("cleanup warning".to_string()),
            last_bucket: Some("bucket-a".to_string()),
            last_object: Some("object-a".to_string()),
            last_at: Some("2026-06-12T00:00:00Z".to_string()),
        };

        assert_eq!(
            format_cleanup_warnings(&warnings),
            "2 warning(s), last message: cleanup warning, bucket: bucket-a, object: object-a, at: 2026-06-12T00:00:00Z"
        );
    }
}
