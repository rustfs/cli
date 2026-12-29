//! Service control commands (restart, stop, freeze, unfreeze).
//!
//! Explicit controls bind a node and generation. With an alias alone, the CLI
//! resolves the only node in the cluster and verifies its generation.

use clap::Subcommand;

use super::get_admin_alias;
use crate::exit_code::ExitCode;
use crate::output::Formatter;

use rc_s3::AdminClient;

/// Service control subcommands
#[derive(Subcommand, Debug)]
pub enum ServiceCommands {
    /// Restart the server (graceful shutdown; process manager relaunches)
    Restart(ActionArgs),

    /// Stop the server gracefully
    Stop(ActionArgs),

    /// Set the service freeze flag (advisory)
    Freeze(ActionArgs),

    /// Clear the service freeze flag
    Unfreeze(ActionArgs),
}

#[derive(clap::Args, Debug)]
pub struct ActionArgs {
    /// Server alias. Multi-node clusters require --node, --etag and --reason.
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
        ServiceCommands::Restart(args) => control("restart", args, formatter).await,
        ServiceCommands::Stop(args) => control("stop", args, formatter).await,
        ServiceCommands::Freeze(args) => control("freeze", args, formatter).await,
        ServiceCommands::Unfreeze(args) => control("unfreeze", args, formatter).await,
    }
}

async fn control(action: &str, args: ActionArgs, formatter: &Formatter) -> ExitCode {
    let (node, etag, reason) = match (args.node, args.etag, args.reason) {
        (None, None, None) if args.request_id.is_none() => {
            return single_node(action, &args.alias, formatter).await;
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
        Err(rc_core::Error::Network(message)) if message.contains("outcome is unknown") => {
            formatter.fail_unknown_write(&message)
        }
        Err(error) => formatter.fail(
            ExitCode::from_i32(error.exit_code()).unwrap_or(ExitCode::GeneralError),
            &error.to_string(),
        ),
    }
}

async fn single_node(action: &str, alias_name: &str, formatter: &Formatter) -> ExitCode {
    let alias = match get_admin_alias(alias_name, formatter) {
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

    super::emit_v5(client.v5_node_action(action).await, formatter)
}
