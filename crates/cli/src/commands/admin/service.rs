//! Service control commands (restart, stop, freeze, unfreeze).
//!
//! A node and generation explicitly select the v5 route. Alias-only service
//! actions keep the v3 protocol, which cannot bind a specific process.

use clap::Subcommand;

use super::get_admin_alias;
use crate::exit_code::ExitCode;
use crate::output::Formatter;
use rc_core::admin::AdminApi;
use rc_s3::AdminClient;

/// Service control subcommands
#[derive(Subcommand, Debug)]
pub enum ServiceCommands {
    /// Restart the server (graceful shutdown; process manager relaunches)
    Restart(ShutdownArgs),

    /// Stop the server gracefully
    Stop(ShutdownArgs),

    /// Set the service freeze flag (advisory)
    Freeze(ActionArgs),

    /// Clear the service freeze flag
    Unfreeze(ActionArgs),
}

#[derive(clap::Args, Debug)]
pub struct ActionArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(clap::Args, Debug)]
pub struct ShutdownArgs {
    /// Server alias. Without --node the legacy request cannot bind a node or process generation.
    pub alias: String,
    /// Exact nodes/<id> resource from the management endpoint's GetCluster response
    #[arg(long, requires_all = ["etag", "reason"])]
    pub node: Option<String>,
    /// Quoted etag for the same node and process generation
    #[arg(long, requires = "node")]
    pub etag: Option<String>,
    /// Maintenance reason, up to 512 UTF-8 bytes
    #[arg(long, requires = "node")]
    pub reason: Option<String>,
    /// Optional lowercase UUIDv4 for reconciling an uncertain response
    #[arg(long, requires = "node")]
    pub request_id: Option<String>,
}

/// Execute a service subcommand
pub async fn execute(cmd: ServiceCommands, formatter: &Formatter) -> ExitCode {
    match cmd {
        ServiceCommands::Restart(args) => shutdown("restart", args, formatter).await,
        ServiceCommands::Stop(args) => shutdown("stop", args, formatter).await,
        ServiceCommands::Freeze(args) => legacy("freeze", args, formatter).await,
        ServiceCommands::Unfreeze(args) => legacy("unfreeze", args, formatter).await,
    }
}

async fn shutdown(action: &str, args: ShutdownArgs, formatter: &Formatter) -> ExitCode {
    let (node, etag, reason) = match (args.node, args.etag, args.reason) {
        (None, None, None) if args.request_id.is_none() => {
            return legacy(action, ActionArgs { alias: args.alias }, formatter).await;
        }
        (Some(node), Some(etag), Some(reason)) => (node, etag, reason),
        _ => {
            return formatter.fail(
                ExitCode::UsageError,
                "Provide --node, --etag and --reason together",
            );
        }
    };
    let alias = match get_admin_alias(&args.alias, formatter) {
        Ok(alias) => alias,
        Err(code) => return code,
    };
    match AdminClient::request_node_control_v5(
        &alias,
        action,
        &node,
        &etag,
        &reason,
        args.request_id.as_deref(),
    )
    .await
    {
        Ok(receipt) => {
            if formatter.is_json() {
                formatter.json(&receipt);
            } else {
                let note = if action == "restart" {
                    " (requires an external process manager to relaunch)"
                } else {
                    ""
                };
                formatter.success(&format!("Service {action} requested on {node}{note}"));
            }
            ExitCode::Success
        }
        Err(error) => formatter.fail(
            ExitCode::from_i32(error.exit_code()).unwrap_or(ExitCode::GeneralError),
            &error.to_string(),
        ),
    }
}

async fn legacy(action: &str, args: ActionArgs, formatter: &Formatter) -> ExitCode {
    let alias = match get_admin_alias(&args.alias, formatter) {
        Ok(alias) => alias,
        Err(code) => return code,
    };
    let client = match AdminClient::for_recovery_write(&alias) {
        Ok(client) => client,
        Err(e) => {
            return formatter.fail(
                ExitCode::GeneralError,
                &format!("Failed to create admin client: {e}"),
            );
        }
    };

    match client.service_action(action).await {
        Ok(result) => {
            if formatter.is_json() {
                formatter.json(&result);
            } else if result.accepted {
                formatter.success(&format!(
                    "Service {action} accepted on `{}`: {}",
                    args.alias, result.message
                ));
            } else {
                formatter.error(&format!(
                    "Service {action} not accepted on `{}`: {}",
                    args.alias, result.message
                ));
                return ExitCode::GeneralError;
            }
            ExitCode::Success
        }
        Err(e) => {
            formatter.error(&format!(
                "Failed to {action} service on `{}`: {e}",
                args.alias
            ));
            ExitCode::GeneralError
        }
    }
}
