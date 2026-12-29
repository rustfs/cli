//! Node-bound responsibility observations; none of these actions verifies object content.

use clap::{Args, Subcommand};
use rc_core::admin::recovery::*;
use rc_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{AdminClient, get_admin_alias, recovery};
use crate::exit_code::ExitCode;
use crate::output::Formatter;

#[derive(Subcommand, Debug)]
pub enum MrfCommands {
    /// Observe one bounded page of node summaries (idle never means data verified)
    Status(PageArgs),
    /// Observe one page of retained responsibilities; does not scan all pages
    List(ListArgs),
    /// Observe one bounded page of active responsibilities
    Active(ListArgs),
    /// Read task attempts and available terminal evidence for the original responsibility
    Diagnostics(TargetArgs),
    /// Read a versioned disposition receipt by its original target and request ID
    Receipt(ReceiptArgs),
    /// Read the original target or action receipt from a Console or CLI reconciliation file
    Reconcile(ReconcileArgs),
    /// Read one responsibility, including Active entries omitted by the list
    Get(TargetArgs),
    /// Refresh bucket identity without reading object payloads
    Refresh(RefreshArgs),
    /// Submit an incarnation-fenced recheck; query the same ID for its later state
    Recheck(RecheckArgs),
    /// Accept unverified risk with an audit record; retain the responsibility
    AcceptRisk(AcceptArgs),
}

#[derive(Args, Debug)]
pub struct PageArgs {
    pub alias: String,
    /// Opaque continuation from the same observation endpoint
    #[arg(long)]
    pub cursor: Option<String>,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    #[command(flatten)]
    pub page: PageArgs,
    #[arg(long, default_value_t = 64, value_parser = clap::value_parser!(u16).range(1..=256))]
    pub limit: u16,
}

#[derive(Args, Debug)]
pub struct TargetArgs {
    pub alias: String,
    /// Node ID returned by an MRF observation; never an arbitrary URL
    #[arg(long)]
    pub node_id: String,
    #[arg(long)]
    pub responsibility_id: String,
}

#[derive(Args, Debug)]
pub struct ReceiptArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    #[arg(long)]
    pub request_id: String,
}

#[derive(Args, Debug)]
pub struct ReconcileArgs {
    pub alias: String,
    /// Reconciliation file exported by Console or an MRF action
    #[arg(long)]
    pub receipt: PathBuf,
}

#[derive(Args, Debug, Default)]
pub struct ActionTracking {
    /// Revision from the current owning-node GET response; requires a stable request ID
    #[arg(long)]
    pub expected_revision: Option<String>,
    /// Save the exact target and request before submitting a versioned disposition
    #[arg(long, requires = "expected_revision")]
    pub receipt: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct RefreshArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    #[arg(long)]
    pub expected_bucket_incarnation: Option<String>,
    #[arg(long, requires = "expected_revision")]
    pub request_id: Option<String>,
    #[command(flatten)]
    pub tracking: ActionTracking,
}

#[derive(Args, Debug)]
pub struct RecheckArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    #[arg(long)]
    pub expected_bucket_incarnation: String,
    #[arg(long, requires = "expected_revision")]
    pub request_id: Option<String>,
    #[command(flatten)]
    pub tracking: ActionTracking,
}

#[derive(Args, Debug)]
pub struct AcceptArgs {
    #[command(flatten)]
    pub target: TargetArgs,
    #[arg(long)]
    pub expected_bucket_incarnation: String,
    #[command(flatten)]
    pub tracking: ActionTracking,
    /// Stable UUID for reconciliation; reuse it only with the identical request
    #[arg(long)]
    pub request_id: String,
    #[arg(long)]
    pub reason: String,
    #[arg(long)]
    pub reference: String,
    #[arg(long, required = true)]
    pub acknowledge_unverified_data_risk: bool,
    #[arg(long)]
    pub acknowledge_unknown_source_incarnation: bool,
    #[arg(long)]
    pub acknowledge_bucket_incarnation_mismatch: bool,
}

impl MrfCommands {
    fn alias(&self) -> &str {
        match self {
            Self::Status(args) => &args.alias,
            Self::List(args) | Self::Active(args) => &args.page.alias,
            Self::Get(args) | Self::Diagnostics(args) => &args.alias,
            Self::Receipt(args) => &args.target.alias,
            Self::Reconcile(args) => &args.alias,
            Self::Refresh(args) => &args.target.alias,
            Self::Recheck(args) => &args.target.alias,
            Self::AcceptRisk(args) => &args.target.alias,
        }
    }

    fn action(&self) -> Result<Option<MrfAction>> {
        let (target, incarnation, action) = match self {
            Self::Refresh(args) => (
                &args.target,
                args.expected_bucket_incarnation.as_ref(),
                "refresh",
            ),
            Self::Recheck(args) => (
                &args.target,
                Some(&args.expected_bucket_incarnation),
                "recheck",
            ),
            Self::AcceptRisk(args) => (
                &args.target,
                Some(&args.expected_bucket_incarnation),
                "acceptUnverifiedRisk",
            ),
            _ => return Ok(None),
        };
        validate_recovery_uuid(&target.responsibility_id)?;
        if let Some(incarnation) = incarnation {
            validate_recovery_uuid(incarnation)?;
        }
        let mut request = MrfActionRequest {
            action: action.into(),
            responsibility_id: target.responsibility_id.clone(),
            expected_bucket_incarnation_id: incarnation.cloned(),
            acknowledge_unverified_data_risk: None,
            acknowledge_unknown_source_incarnation: None,
            acknowledge_bucket_incarnation_mismatch: None,
            reason: None,
            reference: None,
            request_id: None,
        };
        if let Self::AcceptRisk(args) = self {
            validate_recovery_uuid(&args.request_id)?;
            if !args.acknowledge_unverified_data_risk
                || args.reason.trim().is_empty()
                || args.reason.len() > 1024
                || args.reference.trim().is_empty()
                || args.reference.len() > 256
            {
                return Err(Error::InvalidPath("risk acknowledgment, reason (1..1024 bytes), and reference (1..256 bytes) are required".into()));
            }
            request.acknowledge_unverified_data_risk = Some(true);
            request.acknowledge_unknown_source_incarnation =
                Some(args.acknowledge_unknown_source_incarnation);
            request.acknowledge_bucket_incarnation_mismatch =
                Some(args.acknowledge_bucket_incarnation_mismatch);
            request.reason = Some(args.reason.clone());
            request.reference = Some(args.reference.clone());
            request.request_id = Some(args.request_id.clone());
        }
        let tracking = self
            .tracking()
            .ok_or_else(|| Error::InvalidPath("expected an MRF action".into()))?;
        let request_id = match self {
            Self::Refresh(args) => args.request_id.as_ref(),
            Self::Recheck(args) => args.request_id.as_ref(),
            _ => request.request_id.as_ref(),
        };
        if let Some(revision) = &tracking.expected_revision {
            validate_mrf_revision(revision)?;
            let request_id = request_id.ok_or_else(|| {
                Error::InvalidPath("versioned actions require --request-id".into())
            })?;
            validate_recovery_uuid(request_id)?;
            request.request_id = Some(request_id.to_owned());
        }
        Ok(Some(MrfAction {
            node_id: target.node_id.clone(),
            request,
        }))
    }

    fn tracking(&self) -> Option<&ActionTracking> {
        match self {
            Self::Refresh(args) => Some(&args.tracking),
            Self::Recheck(args) => Some(&args.tracking),
            Self::AcceptRisk(args) => Some(&args.tracking),
            _ => None,
        }
    }
}

pub async fn execute(command: MrfCommands, formatter: &Formatter) -> ExitCode {
    let alias = match get_admin_alias(command.alias(), formatter) {
        Ok(alias) => alias,
        Err(code) => return code,
    };
    let connect = if command
        .tracking()
        .is_some_and(|args| args.receipt.is_some())
    {
        AdminClient::for_recovery_write
    } else {
        AdminClient::new
    };
    let client = match connect(&alias) {
        Ok(client) => client,
        Err(error) => {
            formatter.error(&format!("Failed to create admin client: {error}"));
            return ExitCode::GeneralError;
        }
    };
    let endpoints = recovery::Endpoints {
        data: &alias.endpoint,
        admin: client.endpoint(),
    };
    execute_with_api(&command, endpoints, &client, formatter).await
}

async fn execute_with_api(
    command: &MrfCommands,
    endpoints: recovery::Endpoints<'_>,
    api: &dyn RecoveryApi,
    formatter: &Formatter,
) -> ExitCode {
    let action = match command.action() {
        Ok(action) => action,
        Err(error) => return recovery::error("mrf_observation", &error, false, formatter),
    };
    let versioned = command
        .tracking()
        .and_then(|tracking| tracking.expected_revision.as_ref());
    let result = if let Some(action) = &action {
        if let Some(revision) = versioned {
            let versioned = MrfVersionedAction {
                node_id: action.node_id.clone(),
                expected_revision: revision.clone(),
                request: action.request.clone(),
            };
            if let Some(path) = command
                .tracking()
                .and_then(|tracking| tracking.receipt.as_deref())
            {
                let deployment =
                    match write_reconciliation(path, endpoints, action, revision, api).await {
                        Ok(id) => id,
                        Err(error) => {
                            return recovery::error("mrf_observation", &error, false, formatter);
                        }
                    };
                api.mrf_versioned_action_on(&versioned, &deployment).await
            } else {
                api.mrf_versioned_action(&versioned).await
            }
        } else {
            api.mrf_action(action).await
        }
    } else {
        match command {
            MrfCommands::Status(args) => api.mrf_summary(args.cursor.as_deref()).await,
            MrfCommands::List(args) => api.mrf_list(args.page.cursor.as_deref(), args.limit).await,
            MrfCommands::Get(args) => api.mrf_get(&args.node_id, &args.responsibility_id).await,
            MrfCommands::Active(args) => {
                api.mrf_active(args.page.cursor.as_deref(), args.limit)
                    .await
            }
            MrfCommands::Diagnostics(args) => {
                api.mrf_diagnostics(&args.node_id, &args.responsibility_id)
                    .await
            }
            MrfCommands::Receipt(args) => {
                api.mrf_action_receipt(
                    &args.target.node_id,
                    &args.target.responsibility_id,
                    &args.request_id,
                )
                .await
            }
            MrfCommands::Reconcile(args) => reconcile(&args.receipt, endpoints, api).await,
            _ => unreachable!("actions were handled above"),
        }
    };
    match result {
        Ok(observation) => {
            let (code, mut status, message) = outcome(&observation, action.as_ref());
            if versioned.is_some()
                && action
                    .as_ref()
                    .and_then(|action| node_rejection(&observation, action))
                    .is_some()
            {
                status = "rejected";
            }
            recovery::output("mrf_observation", status, message, &observation, formatter);
            if !formatter.is_json() {
                print_observation(&observation, formatter);
            }
            code
        }
        Err(error) => {
            let unknown = action.is_some()
                && !matches!(
                    error,
                    Error::InvalidPath(_)
                        | Error::Auth(_)
                        | Error::UnsupportedFeature(_)
                        | Error::Conflict(_)
                );
            if unknown {
                recovery::error(
                    "mrf_observation",
                    &Error::General(if versioned.is_some() {
                        format!(
                            "Action outcome is unknown: {error}. Query the same node, responsibility and request ID with mrf receipt or mrf reconcile."
                        )
                    } else {
                        format!(
                            "Action outcome is unknown: {error}. Query the same node and responsibility; reconcile risk acceptance using the same request ID and identical fields."
                        )
                    }),
                    true,
                    formatter,
                )
            } else {
                recovery::error("mrf_observation", &error, false, formatter)
            }
        }
    }
}

fn outcome(
    observation: &MrfObservation,
    action: Option<&MrfAction>,
) -> (ExitCode, &'static str, &'static str) {
    if observation.contract_version != 1 || observation.nodes.is_empty() {
        return (
            ExitCode::GeneralError,
            "unknown",
            "Unsupported or empty observation; data remains unverified.",
        );
    }
    if observation
        .nodes
        .iter()
        .all(|node| node.state == "unsupported")
    {
        return (
            ExitCode::UnsupportedFeature,
            "unsupported",
            "Selected nodes do not support MRF management.",
        );
    }
    if let Some(message) = action.and_then(|request| node_rejection(observation, request)) {
        // Keep the legacy status and exit code for scripts. The node error is authoritative.
        return (ExitCode::GeneralError, "unknown", message);
    }
    if !observation.page_complete
        || observation.nodes.iter().any(|node| {
            node.state != "ok"
                || node.reply.is_none()
                || matches!(node.reply, Some(MrfReply::Unknown | MrfReply::Error { .. }))
        })
    {
        return (
            ExitCode::GeneralError,
            if action.is_some() {
                "unknown"
            } else {
                "partial"
            },
            "Observation is incomplete or the action was not confirmed. Inspect node outcomes before retrying.",
        );
    }
    if let Some(request) = action {
        let expected = request.request.acknowledged_state();
        let confirmed = observation.nodes.len() == 1
            && observation.nodes[0].node_id == request.node_id
            && matches!(
                &observation.nodes[0].reply, Some(MrfReply::Action { action }) if action.responsibility_id.eq_ignore_ascii_case(&request.request.responsibility_id)
                    && Some(action.state.as_str()) == expected && !action.data_verified && action.durable_responsibility_retained
            );
        return if confirmed {
            (
                ExitCode::Success,
                "accepted",
                "Action accepted; the responsibility is retained and content is not verified. A recheck is only submitted, not completed.",
            )
        } else {
            (
                ExitCode::GeneralError,
                "unknown",
                "Action receipt did not match the request; query the same responsibility before reconciling.",
            )
        };
    }
    if let [node] = observation.nodes.as_slice()
        && let Some(MrfReply::Receipt { receipt }) = &node.reply
    {
        return if receipt.action.is_some() {
            (
                ExitCode::Success,
                "observed",
                "The original request's retained receipt was observed. Content verification is independent.",
            )
        } else {
            (
                ExitCode::GeneralError,
                "not_observed",
                "No retained receipt for the original request was observed. The outcome remains unknown.",
            )
        };
    }
    if observation.nodes.iter().any(|node| matches!(&node.reply, Some(MrfReply::Get { observation }) if observation.responsibility.is_none())) {
        return (ExitCode::GeneralError, "not_observed", "Responsibility not observed in this runtime. Its final outcome and content integrity are not confirmed.");
    }
    if observation.next_cursor.is_some() {
        return (
            ExitCode::GeneralError,
            "partial",
            "Bounded page observed; more pages remain. Continue explicitly with nextCursor. This is not a frozen snapshot or a complete export.",
        );
    }
    (
        ExitCode::Success,
        "observed",
        "Requested page observed. Idle, absence, and risk acceptance never establish data integrity.",
    )
}

fn node_rejection(observation: &MrfObservation, request: &MrfAction) -> Option<&'static str> {
    let [node] = observation.nodes.as_slice() else {
        return None;
    };
    if node.node_id == request.node_id
        && node.state == "error"
        && let Some(MrfReply::Error { code }) = &node.reply
    {
        rejection_message(code)
    } else {
        None
    }
}

fn rejection_message(code: &str) -> Option<&'static str> {
    Some(match code {
        "stale_generation" | "incarnation_changed" | "not_held" | "revision_changed" => {
            "The owning node rejected the action because the responsibility changed. Read the same target before trying again."
        }
        "request_id_conflict" => {
            "The owning node has a different request for this request ID. Read the retained receipt before taking further action."
        }
        "invalid_action" => {
            "The owning node rejected the action. Review the selected command and fields."
        }
        "identity_unresolved" | "identity_unavailable" => {
            "The owning node could not confirm bucket identity. Inspect storage status and read the same target."
        }
        "checkpoint_unreadable" => {
            "The owning node rejected the action because its checkpoint is unreadable. Retain the checkpoint files and restore a compatible reader."
        }
        "busy" => "The owning node rejected admission. Wait for capacity and read the same target.",
        _ => return None,
    })
}

fn print_observation(observation: &MrfObservation, formatter: &Formatter) {
    formatter.println(&format!(
        "Nodes in this response: {}/{}; observed at {}..{} ms",
        observation.nodes.len(),
        observation.expected_nodes,
        observation.observation_started_at_ms,
        observation.observation_finished_at_ms
    ));
    let mut known_slots = HashSet::new();
    let mut unknown = 0;
    for node in &observation.nodes {
        formatter.println(&format!(
            "\nNode {} ({}) — {}",
            formatter.sanitize_text(&node.node_id),
            formatter.sanitize_text(&node.host),
            formatter.sanitize_text(&node.state)
        ));
        match &node.reply {
            Some(MrfReply::Summary { summary }) => {
                formatter.println(
                    "ACTIVE  HELD  UNKNOWN SOURCE  CHANGED BUCKET  ACCEPTED UNVERIFIED  QUEUED",
                );
                formatter.println(&format!(
                    "{}  {}  {}  {}  {}  {}",
                    summary.active_responsibility_count,
                    summary.held_count,
                    summary.legacy_generation_unknown_count,
                    summary.bucket_incarnation_changed_count,
                    summary.operator_accepted_count,
                    summary.best_effort_queue_depth
                ));
                formatter.println(&format!(
                    "Sampled at: {} ms; checkpoint readable: {}",
                    summary.sampled_at_ms, summary.checkpoint_readable
                ));
                for (label, total) in [
                    ("Scanner heal tasks executed", summary.scanner_heal_executed),
                    ("Read repair tasks executed", summary.read_repair_executed),
                    ("Recreate failure loops", summary.recreate_failed_loops),
                ] {
                    if let Some(total) = total {
                        formatter.println(&format!("{label}: {total}"));
                    }
                }
            }
            Some(MrfReply::List { snapshot, .. }) => {
                formatter.println("RESPONSIBILITY ID  STATUS  BUCKET / OBJECT  VERSION SLOT");
                for row in &snapshot.responsibilities {
                    print_row(row, formatter);
                    if let Some(source) = &row.source_bucket_incarnation_id {
                        known_slots.insert((
                            source.clone(),
                            row.bucket.clone(),
                            row.object.clone(),
                            row.version_id.clone(),
                        ));
                    } else {
                        unknown += 1;
                    }
                }
            }
            Some(MrfReply::Get { observation }) => {
                if let Some(row) = &observation.responsibility {
                    print_row(row, formatter);
                }
                if let Some(revision) = &observation.revision {
                    formatter.println(&format!(
                        "  Record revision: {}",
                        formatter.sanitize_text(revision)
                    ));
                }
            }
            Some(MrfReply::Diagnostics { diagnostics }) => {
                formatter.println(&format!(
                    "Process: {}",
                    formatter.sanitize_text(&diagnostics.process_epoch)
                ));
                for attempt in &diagnostics.attempts {
                    formatter.println(&format!(
                        "  {}  {}  {}  {} ms",
                        formatter.sanitize_text(attempt.task_id.as_deref().unwrap_or("no task")),
                        formatter.sanitize_text(&attempt.source),
                        formatter.sanitize_text(&attempt.admission),
                        attempt.observed_at_ms,
                    ));
                    if let Some(source) = &attempt.task_source {
                        formatter.println(&format!(
                            "    Task source: {}",
                            formatter.sanitize_text(source)
                        ));
                    }
                    if let Some(status) = &attempt.task_status {
                        formatter.println(&format!(
                            "    Task status: {}",
                            formatter.sanitize_text(status)
                        ));
                    }
                }
                if let Some(terminal) = &diagnostics.terminal {
                    formatter.println(&format!(
                        "Retained terminal result: {} ({} ms)",
                        formatter.sanitize_text(&terminal.state),
                        terminal.completed_at_ms,
                    ));
                }
            }
            Some(MrfReply::Receipt { receipt }) => {
                formatter.println(&format!(
                    "Request ID: {}",
                    formatter.sanitize_text(&receipt.request_id)
                ));
                if let Some(action) = &receipt.action {
                    formatter.println(&format!(
                        "State: {}",
                        formatter.sanitize_text(&action.state)
                    ));
                }
                if let Some(actor) = &receipt.actor {
                    formatter.println(&format!("Operator: {}", formatter.sanitize_text(actor)));
                }
            }
            Some(MrfReply::Error { code }) => {
                formatter.println(&format!("Reason: {}", formatter.sanitize_text(code)))
            }
            Some(MrfReply::Action { action }) => formatter.println(&format!(
                "State: {}",
                formatter.sanitize_text(&action.state)
            )),
            _ => {}
        }
    }
    if !known_slots.is_empty() || unknown > 0 {
        formatter.println(&format!("Observed known-source object/version slots in this page: {}; unknown-source responsibilities (not grouped): {unknown}", known_slots.len()));
    }
    if let Some(cursor) = &observation.next_cursor {
        formatter.println(&format!("nextCursor: {}", formatter.sanitize_text(cursor)));
    }
}

fn print_row(row: &MrfResponsibility, formatter: &Formatter) {
    formatter.println(&format!(
        "{}  {}  {} / {}  {}",
        formatter.sanitize_text(&row.responsibility_id),
        formatter.sanitize_text(&row.status),
        formatter.sanitize_text(&row.bucket),
        formatter.sanitize_text(&row.object),
        formatter.sanitize_text(
            row.version_id
                .as_deref()
                .unwrap_or("null slot (not current version)")
        )
    ));
    match row.status.as_str() {
        "blocked_delete_generation_conflict" => {
            if let Some(transaction) = row
                .details
                .get("deleteTransactionId")
                .and_then(serde_json::Value::as_str)
            {
                formatter.println(&format!(
                    "  Delete transaction: {}",
                    formatter.sanitize_text(transaction)
                ));
            }
            formatter.println("  Preserve transaction evidence and resolve the generation conflict before recheck.");
        }
        "blocked_delete_legacy_ambiguous" => {
            formatter.println("  Preserve legacy delete residue and receipts. Resolve the ambiguous delete before recheck.");
        }
        _ => {}
    }
    formatter.println(&format!(
        "  Source incarnation: {}; observed incarnation: {}",
        formatter.sanitize_text(
            row.source_bucket_incarnation_id
                .as_deref()
                .unwrap_or("unknown")
        ),
        formatter.sanitize_text(row.bucket_incarnation_id.as_deref().unwrap_or("unknown"))
    ));
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reconciliation {
    kind: String,
    format_version: u32,
    endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    admin_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deployment_id: Option<String>,
    node_id: String,
    request: MrfActionRequest,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_revision: Option<String>,
}

async fn write_reconciliation(
    path: &Path,
    endpoints: recovery::Endpoints<'_>,
    action: &MrfAction,
    revision: &str,
    api: &dyn RecoveryApi,
) -> Result<String> {
    let file = recovery::prepare_receipt(path)?;
    let owner = api
        .mrf_get(&action.node_id, &action.request.responsibility_id)
        .await?;
    let deployment = recovery::require_deployment(owner.deployment_id.as_deref())?;
    let document = Reconciliation {
        kind: "mrf-reconciliation".into(),
        format_version: 2,
        endpoint: recovery::safe_endpoint(endpoints.data)?,
        admin_endpoint: Some(recovery::safe_endpoint(endpoints.admin)?),
        deployment_id: Some(deployment.into()),
        node_id: action.node_id.clone(),
        request: action.request.clone(),
        expected_revision: Some(revision.into()),
    };
    recovery::save_receipt(file, path, &document)?;
    Ok(deployment.into())
}

fn matches_legacy_disposition(row: &MrfResponsibility, request: &MrfActionRequest) -> bool {
    if !row
        .responsibility_id
        .eq_ignore_ascii_case(&request.responsibility_id)
    {
        return false;
    }
    let expected = request.expected_bucket_incarnation_id.as_deref();
    let same_generation = |actual: Option<&str>| {
        actual
            .zip(expected)
            .is_some_and(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
    };
    match request.action.as_str() {
        "refresh" => match expected {
            Some(_) => same_generation(row.bucket_incarnation_id.as_deref()),
            None => {
                row.source_bucket_incarnation_id.is_none()
                    && row.status == "legacy_generation_unknown"
                    && row
                        .bucket_incarnation_id
                        .as_deref()
                        .is_some_and(|id| validate_recovery_uuid(id).is_ok())
            }
        },
        // Active records carry their generation in the source field.
        "recheck" => {
            row.status == "active"
                && same_generation(row.source_bucket_incarnation_id.as_deref())
                && (row.bucket_incarnation_id.is_none()
                    || same_generation(row.bucket_incarnation_id.as_deref()))
        }
        "acceptUnverifiedRisk" => {
            let Some(accepted) = &row.accepted else {
                return false;
            };
            row.status == "operator_accepted_unverified"
                && same_generation(row.bucket_incarnation_id.as_deref())
                && accepted["requestId"]
                    .as_str()
                    .zip(request.request_id.as_deref())
                    .is_some_and(|(actual, expected)| actual.eq_ignore_ascii_case(expected))
                && accepted["reason"].as_str() == request.reason.as_deref()
                && accepted["reference"].as_str() == request.reference.as_deref()
                && accepted["acknowledgedUnknownSourceIncarnation"].as_bool()
                    == request.acknowledge_unknown_source_incarnation
                && accepted["acknowledgedIncarnationMismatch"].as_bool()
                    == request.acknowledge_bucket_incarnation_mismatch
        }
        _ => false,
    }
}

async fn reconcile(
    path: &Path,
    endpoints: recovery::Endpoints<'_>,
    api: &dyn RecoveryApi,
) -> Result<MrfObservation> {
    let saved: Reconciliation = recovery::read_json(path, 1024 * 1024)?;
    if saved.kind != "mrf-reconciliation"
        || !endpoints.matches(
            saved.format_version,
            &saved.endpoint,
            saved.admin_endpoint.as_deref(),
            saved.deployment_id.as_deref(),
        )?
        || (saved.format_version == 2 && saved.expected_revision.is_none())
    {
        return Err(Error::Conflict(
            "reconciliation file does not identify this deployment or supported action".into(),
        ));
    }
    let node = &saved.node_id;
    let id = &saved.request.responsibility_id;
    validate_mrf_node_id(node)?;
    saved
        .request
        .validate_disposition(saved.expected_revision.as_deref())?;
    let Some(revision) = &saved.expected_revision else {
        let response = api.mrf_get(node, id).await?;
        if let [owner] = response.nodes.as_slice()
            && let Some(MrfReply::Get { observation }) = &owner.reply
            && let Some(row) = &observation.responsibility
            && (owner.node_id != *node || !matches_legacy_disposition(row, &saved.request))
        {
            return Err(Error::Conflict(
                "live responsibility does not match the saved disposition".into(),
            ));
        }
        return Ok(response);
    };
    let request_id = saved
        .request
        .request_id
        .as_deref()
        .ok_or_else(|| Error::InvalidPath("missing saved request ID".into()))?;
    let response = api.mrf_action_receipt(node, id, request_id).await?;
    recovery::confirm_deployment(
        saved.deployment_id.as_deref(),
        response.deployment_id.as_deref(),
    )?;
    if let [node_reply] = response.nodes.as_slice()
        && let Some(MrfReply::Receipt { receipt }) = &node_reply.reply
        && let Some(action) = &receipt.action
    {
        let matches_digest = match (&receipt.actor, &receipt.request_digest) {
            (Some(actor), Some(digest)) => {
                saved.request.receipt_digest(revision, actor)? == *digest
            }
            _ => false,
        };
        if node_reply.node_id != *node
            || !receipt.responsibility_id.eq_ignore_ascii_case(id)
            || !receipt.request_id.eq_ignore_ascii_case(request_id)
            || !action.responsibility_id.eq_ignore_ascii_case(id)
            || action.data_verified
            || !action.durable_responsibility_retained
            || receipt.expected_revision.as_ref() != Some(revision)
            || Some(action.state.as_str()) != saved.request.acknowledged_state()
            || !matches_digest
        {
            return Err(Error::Conflict(
                "retained receipt does not confirm the complete saved disposition".into(),
            ));
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests;
