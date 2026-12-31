# Site replication resync

Configure the alias with its [management endpoint](reference/rc/alias.md). Use a remote site to start a resync. Save the returned `name` and use it for later requests, even though the flag is called `--site` for all three commands.

## Start and inspect a run

List the sites on the source cluster and choose a remote peer. The selector must match exactly one display name, deployment ID or full site resource name. The local site cannot be a resync target.

```sh
rc admin replicate info primary
rc --json admin replicate resync start primary --site edge-eu --yes
```

Copy `name` from the result. For example, if it is `siteResyncs/job-123`, check that run with the following command.

```sh
rc --json admin replicate resync status primary --site siteResyncs/job-123
```

Inspect `progress.state`, `failedBuckets` and the individual bucket results. A successful request can still describe work in progress. The client follows bucket pages and rejects a change of run, site or ETag between pages. It reports a general error if the run is `FAILED` or `CONFLICT` or if `failedBuckets` is positive.

## Cancel a run

For an active run, use its saved name and confirm the cancellation.

```sh
rc admin replicate resync cancel primary --site siteResyncs/job-123 --yes
```

The client reads the current run and submits its ETag. If the revision changed or the reply was lost, inspect the same run before deciding whether to retry. Starting another resync creates a separate request.

## Remove peers

Removal changes the replication topology. It is a separate operation from cancelling a resync. Check the peer list first. To remove one peer, use `rc admin replicate remove primary --site edge-eu`. Repeat `--site` to select more peers. Use `--all` only when dissolving the entire replication group.

The client validates the plan against the current topology revision and submits the returned plan ID. All peers must acknowledge cleanup. V5 rejects forced retirement, including `--force --yes`. If a peer is unavailable, restore connectivity and inspect the topology before retrying.

See the [admin command reference](reference/rc/admin.md) for syntax and related operations.
